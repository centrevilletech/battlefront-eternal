// Shield geometry uses the existing unit sphere. Six directional contacts
// and one clock are shared between eyes. Cull mode selects one surface.
struct Params {
    center_time: vec4f,
    scale_birth: vec4f,
    color_map: vec4f,
    specular_enhanced: vec4f,
    direction_charge: vec4f,
    sunlight_flash: vec4f,
    fade: vec4f,
    impacts: array<vec4f, 6>,
    contacts: array<vec4f, 3>,
}
@group(1) @binding(0) var<storage, read> shells: array<Params>;
@group(1) @binding(1) var clouds: texture_2d<f32>;
@group(1) @binding(2) var filtering: sampler;

struct Vertex {
    @builtin(position) clip: vec4f,
    @location(0) local: vec3f,
    @location(1) uv: vec2f,
    @location(2) normal: vec3f,
    @location(3) view: vec3f,
    @location(4) @interpolate(flat) id: u32,
}

fn project(p: vec3f, uv: vec2f, id: u32, scale: f32) -> Vertex {
    let s = shells[id];
    let pos = s.center_time.xyz + p * s.scale_birth.xyz * scale;
    let view = camera.view * vec4f(pos, 1.);
    let normal = camera.view * vec4f(p / s.scale_birth.xyz, 0.);
    let clip = camera.projection * view;
    return Vertex(vec4f(clip.xy + camera.sample_offset.xy * clip.w,
        (clip.z + clip.w) * 0.5, clip.w), p, uv, normal.xyz, view.xyz, id);
}

@vertex fn shell(@location(0) p: vec3f, @location(1) uv: vec2f, @builtin(instance_index) id: u32) -> Vertex {
    return project(p, uv, id, 1.);
}
@vertex fn veil(@location(0) p: vec3f, @location(1) uv: vec2f, @builtin(instance_index) id: u32) -> Vertex {
    return project(p, uv, id, 1.035);
}

fn hash(pos: vec3f) -> f32 {
    let p = fract(pos * 0.3183099 + vec3f(0.1, 0.2, 0.3)) * 17.;
    return fract(p.x * p.y * p.z * (p.x + p.y + p.z));
}

fn plane(i: vec3f, f: vec2f) -> f32 {
    return mix(mix(hash(i), hash(i + vec3f(1,0,0)), f.x),
               mix(hash(i + vec3f(0,1,0)), hash(i + vec3f(1,1,0)), f.x), f.y);
}

fn noise(p: vec3f) -> f32 {
    let i = floor(p);
    let f = smoothstep(vec3f(0.), vec3f(1.), fract(p));
    return mix(plane(i, f.xy), plane(i + vec3f(0,0,1), f.xy), f.z);
}

// Staggered hexagons. fract keeps negative longitudes continuous.
fn cells(p: vec2f) -> f32 {
    let period = vec2f(1.7320508, 1.);
    let a = (fract(p / period) - 0.5) * period;
    let b = (fract(p / period - 0.5) - 0.5) * period;
    let h = abs(select(b, a, dot(a,a) < dot(b,b)));
    let d = max(dot(h, vec2f(0.8660254, 0.5)), h.y);
    let aa = max(fwidth(d), 0.012);
    return smoothstep(0.5 - aa * 1.4, 0.5, d);
}

fn gaussian(x: f32) -> f32 { return exp(-x * x); }

fn cloud(uv: vec2f, s: Params) -> vec4f {
    return mix(vec4f(0.48, 0.48, 0.48, 0.74),
        textureSample(clouds, filtering, uv + vec2f(s.center_time.w, 0.)), s.color_map.w);
}

// The rings are measured as arc lengths on the original sphere even for
// ellipsoids. Hits and larger pressure waves have different propagation.
fn field(v: Vertex, s: Params, inside: bool, mist: vec4f) -> vec4f {
    let n = normalize(v.normal);
    let eye = normalize(-v.view);
    let p = normalize(v.local);
    let facing = min(abs(dot(n, eye)), 1.);
    let time = s.center_time.w;
    let birth = s.scale_birth.w;
    let enhanced = s.specular_enhanced.w;
    let flash = s.sunlight_flash.w;
    let charge = s.direction_charge.w;
    let fade = s.fade.x;
    let strength = 1. - (1. - charge) * (1. - charge);
    let sun = (camera.view * vec4f(s.direction_charge.xyz, 0.)).xyz;
    let light = sun * inverseSqrt(max(dot(sun, sun), 0.000001));
    let highlight = pow(max(dot(reflect(light, n), eye), 0.), 72.);
    let classic_rim = max(1. - 1.5 * facing * facing, 0.);
    var alpha = classic_rim * mist.a * fade * strength * 0.68;
    var color = s.color_map.rgb * (0.65 + mist.rgb * 0.7)
        + s.specular_enhanced.xyz * highlight * s.sunlight_flash.xyz * 1.7;
    var wave = 0.;
    var core = 0.;
    var blast = 0.;
    for (var i = 0u; i < 6u; i++) {
        // Index the storage arrays in place. Dynamic indexing on a Params
        // value would spill both arrays into function-local memory.
        let hit = shells[v.id].impacts[i];
        let age = time - hit.w;
        let pair = shells[v.id].contacts[i / 2u];
        let contact = select(pair.xy, pair.zw, i % 2u == 1u);
        if age >= 0. && age < 1.15 && contact.x > 0. {
            let arc = acos(clamp(dot(p, hit.xyz), -1., 1.));
            if enhanced > 0.5 && contact.y > 0.5 {
                let front = gaussian((arc - age * 5.) / (0.12 + age * 0.14));
                let wake = gaussian((arc - age * 3.4) / 0.09);
                let wash = exp(-arc * arc / 1.5) * exp(-age * 8.);
                blast += ((front + wake * 0.45) * exp(-age * 3.5) + wash * 0.8) * contact.x;
            }
            let ring = gaussian((arc - age * 2.9) / (0.028 + age * 0.065));
            let echo = gaussian((arc - age * 1.8) / (0.022 + age * 0.04));
            wave += (ring + echo * 0.35) * exp(-age * 3.) * contact.x;
            core += exp(-arc * arc / 0.025) * exp(-age * 9.) * contact.x;
        }
    }
    if enhanced > 0.5 {
        let rim = pow(1. - facing, 2.2);
        let edge = pow(1. - facing, 9.);
        let weights = pow(abs(p), vec3f(5.));
        let lattice = dot(vec3f(cells(p.yz * 19.), cells(p.xz * 19.), cells(p.xy * 19.)),
            weights / max(weights.x + weights.y + weights.z, 0.001));
        let flow = 0.5 + 0.5 * sin(p.y * 36. - time * 3. + sin(p.x * 8. + time) * 0.6);
        let sweep = gaussian((p.y - (birth * 6. - 1.3)) / 0.10) * exp(-birth * 2.);
        let pop = exp(-birth * 12.);
        let stress = (1. - charge) * (0.5 + 0.5 * sin(time * 19. + p.y * 31.));
        let turbulence = noise(p * 9. + vec3f(0.37, -0.23, 0.14) * time);
        let current = p.y * 4. + p.x * 1.8 + turbulence * 1.5 - time * 0.42;
        let thread = 1. - smoothstep(0.012, 0.055 + fwidth(current), abs(fract(current) - 0.5));
        let energized = smoothstep(0.54, 0.79, noise(p * 3. + time * 0.24));
        let plasma = thread * energized * (0.18 + rim * 0.82);
        let detail = lattice * (rim * 0.18 + wave * 0.34 + blast * 0.75 + pop * 0.28 + sweep * 0.3);
        alpha = (0.010 + rim * 0.31 + edge * 0.25 + detail + plasma * 0.42
            + flow * rim * 0.04 + sweep * 0.85 + pop * 0.30) * fade * (0.7 + strength * 0.3);
        color = mix(vec3f(0.08, 0.40, 0.78), vec3f(0.38, 0.83, 1.), rim);
        color += vec3f(0.32, 0.67, 0.93) * (detail * 2. + sweep * 1.8 + pop);
        color += vec3f(0.28, 0.72, 1.) * edge * 1.6;
        color += vec3f(0.35, 0.85, 1.4) * plasma * 2.8;
        color += s.specular_enhanced.xyz * highlight * 0.7;
        color = mix(color, vec3f(0.45, 0.60, 1.), stress * 0.16);
        alpha += blast * fade * 0.65 + mist.r * 0.012 * fade;
        color += vec3f(0.55, 0.85, 1.) * blast * 1.8;
    }
    let hit = (wave * 0.75 + core + flash * (0.2 + classic_rim * 0.8)) * fade;
    alpha += hit * mix(0.24, 0.8, enhanced);
    color += vec3f(0.6, 0.9, 1.) * hit * mix(0.6, 1.5, enhanced);
    alpha *= select(1., 0.22, inside);
    if alpha < 0.002 { discard; }
    return vec4f(color, clamp(alpha, 0., 0.88));
}

@fragment fn exterior(v: Vertex) -> @location(0) vec4f {
    let s = shells[v.id];
    return field(v, s, false, cloud(v.uv, s));
}

@fragment fn interior(v: Vertex) -> @location(0) vec4f {
    let s = shells[v.id];
    let mist = cloud(v.uv, s);
    if s.specular_enhanced.w < 0.5 {
        return field(v, s, true, mist);
    }
    // Keep the center of the viewport clear for the player.
    let p = normalize(v.local);
    var hit = s.sunlight_flash.w * 0.2;
    for (var i = 0u; i < 6u; i++) {
        let impact = shells[v.id].impacts[i];
        let age = s.center_time.w - impact.w;
        if age >= 0. && age < 1.15 {
            let pair = shells[v.id].contacts[i / 2u];
            let contact = select(pair.xy, pair.zw, i % 2u == 1u);
            let proximity = max(dot(p, impact.xyz), 0.);
            hit += pow(proximity, select(64., 8., contact.y > 0.5)) * exp(-age * 9.) * contact.x;
        }
    }
    let edge = smoothstep(0.2, 0.8, length(normalize(v.view).xy));
    let veil_alpha = (0.04 + edge * 0.24) * (0.45 + mist.r * 1.15);
    let alpha = (veil_alpha + exp(-s.scale_birth.w * 12.) * 0.1 + hit * 0.16) * s.fade.x;
    if alpha < 0.002 { discard; }
    let color = mix(vec3f(0.12, 0.52, 0.9), vec3f(0.38, 0.83, 1.), edge);
    return vec4f(color + hit * vec3f(0.3, 0.5, 0.6), min(alpha, 0.34));
}

@fragment fn aura(v: Vertex) -> @location(0) vec4f {
    let s = shells[v.id];
    let facing = min(abs(dot(normalize(v.normal), normalize(-v.view))), 1.);
    let rim = pow(1. - facing, 5.) * smoothstep(0., 0.08, facing);
    let p = normalize(v.local);
    let surge = 0.75 + 0.25 * sin(p.y * 16. + p.x * 11. - s.center_time.w * 3.);
    let ignition = exp(-s.scale_birth.w * 6.);
    let alpha = rim * s.fade.x * (0.35 + ignition * 0.65 + s.sunlight_flash.w * 0.3) * surge;
    if alpha < 0.002 { discard; }
    return vec4f(0.12, 0.52, 1., alpha);
}
