// SQUARE and WISPS share the battle material sampler. The half-size pass
// instead binds its repeating R8 noise field, and the composite reads its
// private layer at exact texel centers.
@group(1) @binding(0) var opaque_depth: texture_depth_2d;
@group(2) @binding(0) var noise_field: texture_3d<f32>;
@group(2) @binding(1) var repeating: sampler;
@group(2) @binding(2) var image: texture_2d<f32>;

struct Vent {
    origin_kind: vec4f,
    direction: vec4f,
    extent: vec4f,
}

struct Steam {
    // Vent time and depth flag, then wisp time and depth flag.
    clocks: vec4f,
    wakes: array<vec4f, 8>,
    motion: array<vec4f, 8>,
    vents: array<Vent, 32>,
    sources: array<vec4f, 9>,
    directions: array<vec4f, 9>,
    wisp_wakes: array<vec4f, 8>,
    wisp_motion: array<vec4f, 8>,
    seeds: array<vec4f, 144>,
}
@group(3) @binding(0) var<uniform> steam: Steam;

fn project(view: vec4f) -> vec4f {
    let p = camera.projection * view;
    return vec4f(p.xy + camera.sample_offset.xy * p.w, .5 * (p.z + p.w), p.w);
}

fn linear_depth(z: f32) -> f32 {
    let ndc = z * 2. - 1.;
    let p = camera.projection;
    let denom = ndc * p[2].w - p[2].z;
    if abs(denom) < 1e-7 { return 1e6; }
    return (ndc * p[3].w - p[3].z) / denom;
}

fn surface(pixel: vec2f) -> f32 {
    return linear_depth(textureLoad(opaque_depth, vec2i(pixel), 0));
}

struct Card {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) color: vec4f,
    @location(2) depth: f32,
    @location(3) @interpolate(flat) softness: f32,
}

@vertex
fn square(@location(0) center: vec4f, @location(1) spin: vec2f, @location(2) tint: vec4f,
          @location(3) axis_u: vec3f, @location(4) axis_v: vec3f,
          @builtin(vertex_index) id: u32) -> Card {
    // Descriptor::corner in strip order 1,2,0,3. Dust runs U down the
    // square, V across, with height scale already applied to the axes.
    let uv = vec2f(1. - f32(id >> 1u), f32(id & 1u));
    let corner = uv * 2. - 1.;
    let turned = corner * cos(spin.x) + vec2f(-corner.y, corner.x) * sin(spin.x);
    let world = center.xyz + (axis_u * turned.x + axis_v * turned.y) * (.5 * center.w);
    let view = camera.view * vec4f(world, 1.);
    return Card(project(view), uv, vec4f(tint.rgb, tint.a * spin.y),
                -view.z, clamp(center.w * .1, .5, 3.));
}

@fragment
fn haze(v: Card) -> @location(0) vec4f {
    var color = textureSampleBias(image, repeating, v.uv, camera.sample_offset.z) * v.color;
    let fade = camera.fade_resolution.xy;
    let near = clamp((fade.y - v.depth) / max(fade.y - fade.x, 1.), 0., 1.);
    color.a *= near * near;
    if camera.effects.x > .5 {
        color.a *= smoothstep(0., v.softness, surface(v.position.xy) - v.depth);
    }
    if color.a < .002 { discard; }
    return color;
}

fn vent_right(up: vec3f) -> vec3f {
    var right = cross(up, vec3f(0., 0., 1.));
    if dot(right, right) < .01 { right = cross(up, vec3f(1., 0., 0.)); }
    return normalize(right);
}

fn wake_delta(world: vec3f, wake: vec4f, motion: vec4f, age: f32) -> vec3f {
    var delta = world - (wake.xyz + motion.xyz * age * .18);
    delta.y -= clamp(delta.y, .15, 1.65);
    return delta;
}

fn wake_fade(dist2: f32, radius: f32, strength: f32) -> f32 {
    return 1. - clamp(exp(-dist2 / (radius * radius)) * strength * .94, 0., .98);
}

// PlaneGeometry strip order 0,2,1,3, with V=1 at the top.
fn plane_uv(id: u32) -> vec2f {
    return vec2f(f32(id >> 1u), 1. - f32(id & 1u));
}

struct Wisp {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) world: vec3f,
    @location(2) @interpolate(flat) alpha: f32,
    @location(3) depth: f32,
    @location(4) @interpolate(flat) turn: f32,
}

@vertex
fn wisp(@builtin(vertex_index) id: u32, @builtin(instance_index) index: u32) -> Wisp {
    let seed = steam.seeds[index];
    let i = u32(seed.x);
    let source = steam.sources[i];
    if source.w <= 0. {
        var rejected: Wisp;
        rejected.position = vec4f(2., 2., 2., 1.);
        return rejected;
    }
    let direction = steam.directions[i];
    let up = normalize(direction.xyz + vec3f(0., 1e-6, 0.));
    let right = vent_right(up);
    let forward = cross(right, up);
    let pipe = direction.w > .5;
    let time = steam.clocks.z;
    let life = select(3.6, .72, pipe);
    let elapsed = time + seed.y * life;
    let age = elapsed - life * floor(elapsed / life);
    let t = age / life;
    let angle = seed.z * 6.2831853;
    let r = select(.15 + seed.w * .9, .07, pipe);
    let origin = source.xyz + right * cos(angle) * r + forward * sin(angle) * r;
    var world = origin + up * age * select(1.25 + seed.w * .45, 4.2, pipe);
    world += (right * sin(time * .45 + angle + t * 2.) + forward * cos(time * .37 + angle + t * 2.))
        * t * t * select(.75, .15, pipe);
    for (var j = 0u; j < 8u; j++) {
        let wake = steam.wisp_wakes[j];
        let a = time - wake.w;
        if a >= 0. && a < 2. {
            var delta = world - wake.xyz;
            delta.y -= clamp(delta.y, .1, 1.6);
            let motion = steam.wisp_motion[j];
            let force = exp(-dot(delta, delta) * 1.5) * exp(-a * 1.5) * motion.w;
            world += motion.xyz * force * .12;
        }
    }
    let size = select(mix(.65, 2.2, t), mix(.18, .85, t), pipe) * (.8 + seed.w * .35);
    let uv = plane_uv(id);
    let corner = uv - .5;
    let axes = transpose(camera.view);
    world += axes[0].xyz * corner.x * size + axes[1].xyz * corner.y * size;
    let view = camera.view * vec4f(world, 1.);
    let alpha = source.w * smoothstep(0., .12, t) * (1. - smoothstep(.35, 1., t))
        * select(.2, .16, pipe);
    return Wisp(project(view), uv, world, alpha, -view.z, angle + t * .4);
}

@fragment
fn smoke(v: Wisp) -> @location(0) vec4f {
    let p = v.uv - .5;
    // The GL texture rotation is column-major, opposite the square's spin.
    let uv = p * cos(v.turn) + vec2f(p.y, -p.x) * sin(v.turn) + .5;
    let texel = textureSampleBias(image, repeating, clamp(uv, vec2f(0.), vec2f(1.)), camera.sample_offset.z);
    var alpha = texel.a * v.alpha * (1. - smoothstep(.12, .25, dot(p, p)));
    for (var j = 0u; j < 8u; j++) {
        let wake = steam.wisp_wakes[j];
        let age = steam.clocks.z - wake.w;
        if age >= 0. && age < 2. {
            let motion = steam.wisp_motion[j];
            let delta = wake_delta(v.world, wake, motion, age);
            alpha *= wake_fade(dot(delta, delta), .55 + age * .42, motion.w * exp(-age * 1.8));
        }
    }
    if steam.clocks.w > .5 {
        alpha *= smoothstep(0., .35, surface(v.position.xy) - v.depth);
    }
    if alpha < .002 { discard; }
    return vec4f(mix(vec3f(.38, .44, .51), vec3f(.82, .87, .92), texel.r), alpha);
}
