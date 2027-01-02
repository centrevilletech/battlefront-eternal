@group(1) @binding(0) var<uniform> water: WaterDraw;
@group(2) @binding(0) var ripple_map: texture_2d<f32>;
@group(1) @binding(5) var ripple_sampler: sampler;

fn project_contact(point: vec3f) -> vec4f {
    let clip = camera.projection * camera.view * vec4f(point, 1.);
    return vec4f(clip.xy + camera.sample_offset.xy * clip.w, (clip.z + clip.w) * .5, clip.w);
}

struct Ring {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) alpha: f32,
}

@vertex
fn ring(@location(0) point: vec3f, @location(1) uv: vec2f, @location(2) alpha: f32) -> Ring {
    return Ring(project_contact(point), uv, alpha);
}

@fragment
fn ring_color(r: Ring) -> @location(0) vec4f {
    return vec4f(1., 1., 1., textureSampleBias(ripple_map, ripple_sampler, r.uv, camera.sample_offset.z).a * r.alpha);
}

struct Shore {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) phase: f32,
    @location(2) pulse: f32,
    @location(3) world: vec2f,
    @location(4) @interpolate(flat) splash: u32,
}

@vertex
fn shore(@builtin(vertex_index) index: u32, @location(0) point: vec4f, @location(1) phase: f32) -> Shore {
    // The second draw starts at vertex 4 and shares the same instance rows.
    let splash = index >= 4u;
    let uv = vec2f(f32(index & 1u), 1. - f32((index >> 1u) & 1u));
    let normal = point.zw;
    let tangent = vec2f(-normal.y, normal.x);
    let time = water.clocks.w;
    let lap = .5 + .5 * sin(time * 1.35 + phase * 6.283);
    let event_phase = fract(time * .115 + phase);
    let pulse = sin(clamp(event_phase / .16, 0., 1.) * 3.14159);
    let width = mix(.28, .64, lap);
    var at = point.xy + tangent * (uv.x - .5) * 1.85;
    at += normal * select(.03 + uv.y * width, .06 + uv.y * .09, splash);
    let y = water.phase.w + water.clocks.y + .024 + select(0., uv.y * (.08 + .27 * pulse), splash);
    return Shore(project_contact(vec3f(at.x, y, at.y)), uv, phase, pulse, at, select(0u, 1u, splash));
}

fn shore_hash(p: vec2f) -> f32 {
    return fract(sin(dot(p, vec2f(127.1, 311.7))) * 43758.5453);
}

@fragment
fn shore_color(v: Shore) -> @location(0) vec4f {
    let uv = v.uv;
    let time = water.clocks.w;
    let ends = smoothstep(0., .16, uv.x) * (1. - smoothstep(.84, 1., uv.x));
    var alpha: f32;
    if v.splash != 0u {
        let column = floor(uv.x * 13.);
        let center = .2 + shore_hash(vec2f(column, v.phase)) * .5;
        let drop = vec2f((fract(uv.x * 13.) - .5) * 3.2, (uv.y - center) * 8.);
        alpha = (1. - smoothstep(.35, 1., length(drop))) * ends * v.pulse * .28;
    } else {
        let ripple = sin(uv.y * 18. - time * 1.7 + v.phase * 6.283 + sin(uv.x * 15.) * .5);
        let flecks = shore_hash(floor(uv * vec2f(55., 18.) + vec2f(time * .35, 0.)));
        let band = pow(max(ripple, 0.), 3.) * (.3 + .7 * flecks);
        let edge = smoothstep(0., .08, uv.y) * (1. - smoothstep(.45, 1., uv.y));
        alpha = band * edge * ends * .38;
    }
    alpha *= 1. - smoothstep(28., 40., distance(camera.eye_time.xz, v.world));
    if alpha < .006 { discard; }
    return vec4f(.66, .76, .73, alpha);
}
