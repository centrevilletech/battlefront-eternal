// One publication, three clocks. Scene pixels and projection come from
// the eye being drawn, including its asymmetric lens and raster offset.
struct Fountain {
    clocks: vec4f,
    sky_tier: vec4f,
    sun: vec4f,
    sunlight: vec4f,
    sources: array<vec4f, 5>,
    levels: array<vec4f, 5>,
    basins: array<vec4f, 5>,
    wakes: array<vec4f, 8>,
    motion: array<vec4f, 8>,
    spray_sources: array<vec4f, 5>,
    spray_wakes: array<vec4f, 8>,
    spray_motion: array<vec4f, 8>,
}
@group(1) @binding(0) var<uniform> water: Fountain;
@group(1) @binding(1) var atlas: texture_2d<f32>;
@group(1) @binding(2) var foam_map: texture_2d<f32>;
@group(1) @binding(3) var repeating: sampler;
@group(1) @binding(4) var clamped: sampler;
@group(2) @binding(0) var scene: texture_2d<f32>;
@group(2) @binding(1) var opaque: texture_depth_2d;

const G = 9.81;
const APEX = 8.;
const TAU = 6.2831853;
const LIP = 4.;
const FOOT = 4.82;
const SIDES = 12.;
const WIND = vec3f(.45, 0., .2);

fn project(view: vec4f) -> vec4f {
    let clip = camera.projection * view;
    return vec4f(clip.xy + camera.sample_offset.xy * clip.w, .5 * (clip.z + clip.w), clip.w);
}

fn normal_or(v: vec3f, fallback: vec3f) -> vec3f {
    let len2 = dot(v, v);
    return select(fallback, v * inverseSqrt(max(len2, 1e-12)), len2 > 1e-12);
}

fn eye_ray(world: vec3f) -> vec3f {
    return normal_or(camera.eye_time.xyz - world, vec3f(0., 0., 1.));
}

fn surface(uv: vec2f) -> f32 {
    let size = vec2i(textureDimensions(opaque));
    let pixel = clamp(vec2i(uv * vec2f(size)), vec2i(0), size - 1);
    let ndc = textureLoad(opaque, pixel, 0) * 2. - 1.;
    let p = camera.projection;
    let denom = ndc * p[2].w - p[2].z;
    if abs(denom) < 1e-7 { return 1e6; }
    return (ndc * p[3].w - p[3].z) / denom;
}

fn screen_uv(pixel: vec2f) -> vec2f {
    return pixel / camera.fade_resolution.zw;
}

fn pixel_width(center: vec3f) -> f32 {
    let depth = -(camera.view * vec4f(center, 1.)).z;
    return 2. * max(depth, .1) / (camera.projection[1].y * camera.fade_resolution.w);
}

// All fountain packets request depth, independently of the stock particle setting.
fn softly(uv: vec2f, depth: f32, reach: f32) -> f32 {
    let fade = camera.fade_resolution.xy;
    let amount = clamp((fade.y - depth) / max(fade.y - fade.x, 1.), 0., 1.);
    return amount * smoothstep(.4, 1.2, depth) * smoothstep(0., reach, surface(uv) - depth);
}

fn square(x: f32) -> f32 { return x * x; }
fn direction(a: f32) -> vec2f { return vec2f(cos(a), sin(a)); }
fn horizontal(p: vec2f, y: f32) -> vec3f { return vec3f(p.x, y, p.y); }

fn hash1(p: f32) -> f32 {
    var q = fract(p * .1031);
    q *= q + 33.33;
    return fract(q * (q + q));
}

fn hash4(p: f32) -> vec4f {
    var q = fract(p * vec4f(.1031, .1030, .0973, .1099));
    q = q + dot(q, q.wzxy + 33.33);
    return fract((q.xxyz + q.yzzw) * q.zywx);
}

fn noise1(p: f32) -> f32 {
    let i = floor(p);
    let f = fract(p);
    return mix(hash1(i), hash1(i + 1.), f * f * (3. - 2. * f));
}

fn hash3(p: vec3f) -> f32 {
    var q = fract(p * .1031);
    q = q + dot(q, q.zyx + 31.32);
    return fract((q.x + q.y) * q.z);
}

fn noise3(p: vec3f) -> f32 {
    let i = floor(p);
    let f = smoothstep(vec3f(0.), vec3f(1.), fract(p));
    let a = mix(hash3(i), hash3(i + vec3f(1., 0., 0.)), f.x);
    let b = mix(hash3(i + vec3f(0., 1., 0.)), hash3(i + vec3f(1., 1., 0.)), f.x);
    let c = mix(hash3(i + vec3f(0., 0., 1.)), hash3(i + vec3f(1., 0., 1.)), f.x);
    let d = mix(hash3(i + vec3f(0., 1., 1.)), hash3(i + 1.), f.x);
    return mix(mix(a, b, f.y), mix(c, d, f.y), f.z);
}

// Integrate the umbrella, central jet and crown along the sun ray.
fn plume_light(p: vec3f) -> f32 {
    let light = -camera.sun.xyz;
    let reach = max(APEX + .4 - p.y, 0.) / max(light.y, .2);
    var density = 0.;
    for (var k = 0u; k < 8u; k++) {
        let q = p + light * reach * (f32(k) + .5) / 8.;
        let radius = .6 + 1.45 * sqrt(max(2. * (APEX * .9 - q.y) / G, 0.));
        density += .9 * exp(-square((length(q.xz) - radius) / .3)) * step(q.y, APEX * .95) * reach / 8.;
    }
    let l2 = max(dot(light.xz, light.xz), 1e-4);
    let t = -dot(p.xz, light.xz) / l2;
    let h = p.y + light.y * t;
    let radius = .15 + .05 * clamp(h, 0., APEX);
    let miss = length(p.xz + light.xz * t);
    let span = sqrt(max(radius * radius - miss * miss, 0.)) / sqrt(l2);
    if h < APEX * .8 { density += 2.5 * clamp(t + span, 0., 2. * span); }
    let crown = vec3f(0., APEX * .88, 0.) - p;
    let along = dot(crown, light);
    let across = sqrt(max(1. - (dot(crown, crown) - along * along), 0.));
    density += .8 * clamp(along + across, 0., 2. * across);
    return .25 + .75 * exp(-.7 * density);
}

fn sun_color() -> vec3f {
    let sun = camera.sunlight.rgb;
    return mix(sun, vec3f(dot(sun, vec3f(.3333))), .35);
}

fn sky_above() -> vec3f {
    return camera.top.rgb * 1.3 + vec3f(.1, .13, .27);
}

fn sky_fill(n: vec3f) -> vec3f {
    let above = mix(camera.ambient.rgb, camera.top.rgb, .5) * 1.4 + vec3f(.06, .08, .14);
    return mix(above, camera.bottom.rgb * .85, .3 * max(-n.y, 0.));
}

fn sky_reflect(ray: vec3f) -> vec3f {
    let above = sky_above();
    let around = mix(above, camera.bottom.rgb, .3);
    if ray.y > 0. { return mix(around, above, smoothstep(0., .6, ray.y)); }
    return mix(around, camera.bottom.rgb * .6, smoothstep(0., .4, -ray.y));
}

fn forward_scatter(eye: vec3f) -> f32 {
    let c = dot(-eye, -camera.sun.xyz);
    return min(.7975 / pow(max(1.2025 - .9 * c, .001), 1.5), 2.5);
}

fn soften(c: vec3f) -> vec3f {
    let m = max(c.r, max(c.g, c.b));
    if m > .8 { return c * ((.8 + .15 * (1. - exp(-(m - .8) / .15))) / m); }
    return c;
}

fn spray_light(n: vec3f, eye: vec3f, lit: f32) -> vec3f {
    let face = clamp(dot(n, -camera.sun.xyz) * .6 + .4, 0., 1.);
    return soften(sky_fill(n) * .9 + sun_color() * lit * (.65 * face * face + .6 * forward_scatter(eye)));
}

// Premultiplied transmission, reflection and white water. Keep sharp
// highlights above one until the scene's normal HDR resolve.
fn flowing(uv: vec2f, n: vec3f, eye: vec3f, lit: f32, air: f32, thick: f32,
           alpha: f32, bend: f32, blur: f32, ripple: vec3f) -> vec4f {
    let light = -camera.sun.xyz;
    let sun = sun_color();
    let grazing = 1. - clamp(dot(n, eye), 0., 1.);
    let nl = dot(n, light);
    let fresnel = .02 + .98 * pow(grazing, 5.);
    let phase = forward_scatter(eye);
    let scatter = sky_fill(n) + sun * lit * (.62 * max(nl, 0.) + .14 * (nl * .5 + .5)
                                          + .8 * phase * (1. - .5 * thick));
    var clear = sky_reflect(reflect(-eye, n)) * fresnel + sun * lit * phase * .45 * pow(grazing, 1.5);
    if air < .85 {
        let shift = (camera.view * vec4f(n, 0.)).xy * vec2f(bend, -bend);
        let at = clamp(uv + shift, vec2f(.002), vec2f(.998));
        let behind = textureSampleLevel(scene, clamped, at, blur).rgb;
        clear += (behind * vec3f(.84, .95, .97) + vec3f(0., .015, .025)) * (1. - fresnel);
    } else {
        clear += sky_fill(n) * .6 * (1. - fresnel);
    }
    let opacity = .88 + .12 * thick;
    let halfway = normal_or(light + eye, n);
    let facet = normal_or(n + ripple, n);
    let spec = pow(max(dot(n, halfway), 0.), 220.) * 1.5 + pow(max(dot(facet, halfway), 0.), 500.) * 5.;
    let color = mix(soften(clear), soften(scatter) * opacity, air) + sun * spec * lit * (1. - .6 * air);
    return vec4f(color * alpha, alpha * mix(1., opacity, air));
}
