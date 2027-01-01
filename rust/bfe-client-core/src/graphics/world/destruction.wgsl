// The destruction clock rebases together with the live birth times. It
// can differ from the camera clock, including in a paused or replayed view.
struct Conditions {
    smoke_time_wind: vec4f,
    hot_time: f32,
}
@group(1) @binding(0) var opaque_depth: texture_depth_2d;
@group(2) @binding(0) var<uniform> conditions: Conditions;

fn project(view: vec4f) -> vec4f {
    let clip = camera.projection * view;
    return vec4f(clip.xy + camera.sample_offset.xy * clip.w, (clip.z + clip.w) * .5, clip.w);
}

fn fog(depth: f32) -> f32 {
    let range = camera.fog_range_lights.xy;
    return clamp((depth - range.x) / max(range.y - range.x, 1.), 0., 1.);
}

// Use the current eye's projection to undo the WebGPU clip-depth mapping.
fn soft(pixel: vec2f, depth: f32, reach: f32) -> f32 {
    if camera.effects.x < .5 || reach <= 0. { return 1.; }
    let ndc = textureLoad(opaque_depth, vec2i(pixel), 0) * 2. - 1.;
    let p = camera.projection;
    let denominator = ndc * p[2].w - p[2].z;
    if abs(denominator) < 1e-7 { return 1.; }
    let surface = (ndc * p[3].w - p[3].z) / denominator;
    return smoothstep(0., reach, surface - depth);
}

struct Birth {
    @location(0) origin: vec4f,    // world position and time
    @location(1) velocity: vec4f,  // velocity and lifetime
    @location(2) shape: vec4f,     // start and end radius, gravity, drag
    @location(3) style: vec4f,     // kind, seed, strength, floor height or tint
}

struct Motion {
    position: vec3f,
    velocity: vec3f,
    seconds: f32,
    age: f32,
}

fn advance(b: Birth, time: f32) -> Motion {
    let t = max(time - b.origin.w, 0.);
    let age = clamp(t / max(b.velocity.w, .001), 0., 1.);
    let drag = max(b.shape.w, .01);
    let decay = exp(-drag * t);
    let terminal = vec3f(0., -9.8 * b.shape.z, 0.) / drag;
    let initial = b.velocity.xyz - terminal;
    let position = b.origin.xyz + initial * (1. - decay) / drag + terminal * t;
    return Motion(position, initial * decay + terminal, t, age);
}

fn rotate(point: vec2f, angle: f32) -> vec2f {
    return point * cos(angle) + vec2f(-point.y, point.x) * sin(angle);
}

fn direction(velocity: vec2f, epsilon: f32) -> vec2f {
    let speed = length(velocity);
    return select(vec2f(0., 1.), velocity / max(speed, epsilon), speed > epsilon);
}

// PlaneGeometry's top-left, bottom-left, top-right, bottom-right strip.
fn uv_at(id: u32) -> vec2f {
    return vec2f(f32(id >> 1u), 1. - f32(id & 1u));
}

fn floor_quad(p: vec3f, height: f32, spread: vec2f) -> vec4f {
    return camera.view * vec4f(p.x + spread.x, height, p.z + spread.y, 1.);
}

struct Particle {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) depth: f32,
    @location(2) @interpolate(flat) state: vec4f, // age, seed, strength, kind
    @location(3) @interpolate(flat) look: vec4f,  // tone, heat, seconds, spin or flash tint
    @location(4) @interpolate(flat) sun: vec3f,
}

@vertex
fn hot(b: Birth, @builtin(vertex_index) id: u32) -> Particle {
    // The blast schedules its two flashes separately. Clamping a future
    // birth to age zero would draw the second flash at peak brightness too.
    if b.origin.w > conditions.hot_time {
        var hidden: Particle;
        hidden.position = vec4f(2., 2., 2., 1.);
        return hidden;
    }
    let motion = advance(b, conditions.hot_time);
    var p = motion.position;
    var v = motion.velocity;
    let t = motion.seconds;
    let kind = b.style.x;
    let seed = b.style.y;
    let floor_y = b.style.w;
    if kind < .5 && p.y < floor_y {
        p.y = floor_y + (floor_y - p.y) * .3;
        v *= vec3f(.55, -.3, .55);
    }
    if kind > 3.5 {
        p.x += sin(seed * 7.1 + t * 2.3) * .12 * t;
        p.z += cos(seed * 5.3 + t * 1.9) * .12 * t;
    }
    let life = 1. - motion.age;
    let size = mix(b.shape.x, b.shape.y, 1. - life * life);
    let uv = uv_at(id);
    let corner = uv * 2. - 1.;
    var view: vec4f;
    if kind > 2.5 && kind < 3.5 {
        view = floor_quad(p, floor_y + .04, rotate(corner, seed * 6.2832) * size);
    } else {
        view = camera.view * vec4f(p, 1.);
        var offset: vec2f;
        if kind < .5 {
            let along = direction((camera.view * vec4f(v, 0.)).xy, 1e-4);
            let across = vec2f(-along.y, along.x);
            let reach = clamp(length(v) * .03, size * 2., .45);
            offset = across * corner.x * size + along * (uv.y - 1.) * reach;
        } else {
            let angle = seed * 6.2832 + t * select(0., 1.2, kind < 1.5) * (fract(seed * 13.7) - .5);
            offset = rotate(corner, angle) * size;
        }
        view += vec4f(offset, 0., 0.);
    }
    return Particle(project(view), uv, -view.z, vec4f(motion.age, seed, b.style.z, kind),
                    vec4f(0., 0., 0., b.style.w), vec3f(0.));
}

@vertex
fn smoke(b: Birth, @location(4) look: vec4f, @builtin(vertex_index) id: u32) -> Particle {
    let motion = advance(b, conditions.smoke_time_wind.x);
    var p = motion.position;
    let t = motion.seconds;
    let kind = b.style.x;
    let seed = b.style.y;
    let floor_y = b.style.w;
    let spin = look.w * t;
    var size = b.shape.x;
    let uv = uv_at(id);
    var corner = uv * 2. - 1.;
    var view: vec4f;
    if kind > 1.5 {
        view = floor_quad(p, floor_y + .03, rotate(corner, seed * 6.2832) * size);
    } else {
        let wind = conditions.smoke_time_wind.yzw * look.z;
        if kind < .5 {
            p += wind * t * smoothstep(0., 1.5, t);
            p.x += sin(seed * 11. + t * .7) * .15 * t;
            p.z += cos(seed * 7. + t * .6) * .15 * t;
            size = mix(b.shape.x, b.shape.y, 1. - pow(1. - motion.age, 2.4));
        } else if p.y < floor_y {
            p.y = floor_y + (floor_y - p.y) * .25;
        }
        if kind > .5 {
            corner.y *= .55 + .45 * abs(sin(seed * 9. + spin * .6));
        }
        var offset = rotate(corner, seed * 6.2832 + spin) * size;
        if kind < .5 {
            let speed = (camera.view * vec4f(motion.velocity + wind, 0.)).xy;
            let along = direction(speed, 1e-3);
            // Add stretch along the projected flow, retaining the width.
            offset += along * dot(offset, along) * min(length(speed) * .45, 1.);
        }
        view = camera.view * vec4f(p, 1.) + vec4f(offset, 0., 0.);
    }
    let sun = (camera.view * vec4f(-camera.sun.xyz, 0.)).xyz;
    return Particle(project(view), uv, -view.z, vec4f(motion.age, seed, b.style.z, kind),
                    vec4f(look.xy, t, spin), sun * inverseSqrt(max(dot(sun, sun), 1e-10)));
}

fn hash(p: vec2f) -> f32 {
    return fract(sin(dot(p, vec2f(127.1, 311.7))) * 43758.5453);
}

// Value noise and its analytic slope. The smoke lighting uses both.
fn noise(p: vec2f) -> vec3f {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3. - 2. * f);
    let du = 6. * f * (1. - f);
    let a = hash(i);
    let b = hash(i + vec2f(1., 0.));
    let c = hash(i + vec2f(0., 1.));
    let d = hash(i + 1.);
    let k = a - b - c + d;
    let value = a + (b - a) * u.x + (c - a) * u.y + k * u.x * u.y;
    return vec3f(value, du * (vec2f(b - a, c - a) + k * u.yx));
}

fn billows(p: vec2f) -> vec3f {
    var sum = vec3f(0.);
    var amplitude = 0.5;
    var frequency = 1.;
    for (var i = 0; i < 4; i++) {
        let n = noise(p * frequency + f32(i) * 7.31);
        sum += vec3f(amplitude * n.x, amplitude * frequency * n.yz);
        amplitude *= .5;
        frequency *= 2.07;
    }
    return sum;
}

fn heat(h: f32) -> vec3f {
    var color = mix(vec3f(.16, .012, 0.), vec3f(1., .2, .02), smoothstep(0., .3, h));
    color = mix(color, vec3f(1.75, .68, .12), smoothstep(.28, .62, h));
    return mix(color, vec3f(2.5, 2.1, 1.45), smoothstep(.64, 1., h));
}

@fragment
fn fire(v: Particle) -> @location(0) vec4f {
    let age = v.state.x;
    let seed = v.state.y;
    let kind = v.state.w;
    let q = v.uv * 2. - 1.;
    let r2 = dot(q, q);
    var color: vec3f;
    var alpha: f32;
    var reach = 0.;
    if kind < .5 {
        // A cooling spark trails its head. Fade close streaks out sooner.
        let head = v.uv.y;
        alpha = pow(max(1. - abs(q.x), 0.), 1.6) * smoothstep(0., .6, head)
            * (1. - smoothstep(.7, 1., age)) * smoothstep(.8, 2.5, v.depth);
        color = heat(.88 - age * .75) * (.7 + .5 * head);
    } else if kind < 1.5 {
        let n = billows(q * 1.45 + vec2f(seed * 23., seed * 7. - age * 2.4)).x;
        let density = 1. - r2 * 1.1 + (n - .5) * 1.5 - age * .5;
        alpha = smoothstep(0., .32, density) * smoothstep(0., .05, age)
            * (1. - smoothstep(.5, 1., age));
        color = heat(clamp(density * 1.25 - age * .75 + .2, 0., 1.)) * (.75 + .5 * n);
        reach = .3;
    } else if kind < 2.5 {
        let core = exp(-r2 * 12.);
        let halo = exp(-r2 * 3.5);
        alpha = (core + halo * .3) * (1. - age) * (1. - age);
        let warm = mix(vec3f(1.7, .8, .3), vec3f(2.6, 2.3, 1.9), core);
        let cold = mix(vec3f(.45, .75, 2.2), vec3f(2.3, 2.6, 3.), core);
        color = mix(warm, cold, clamp(v.look.w, 0., 1.));
        reach = .2;
    } else if kind < 3.5 {
        alpha = exp(-r2 * 3.) * pow(1. - age, 1.6) * (1. - smoothstep(.8, 1., sqrt(r2)));
        color = vec3f(1.5, .75, .3);
    } else {
        let flicker = .55 + .45 * sin(seed * 40. + age * 31.) * sin(seed * 13. + age * 17.);
        alpha = exp(-r2 * 3.2) * flicker * smoothstep(0., .1, age)
            * (1. - smoothstep(.55, 1., age));
        color = heat(.78 - age * .45);
    }
    // Noise can otherwise keep the edge of a rotating fire quad fully
    // bright. Fade the round sprites before the square boundary, leaving
    // the head of a spark and the separate floor glow intact.
    if (kind > .5 && kind < 2.5) || kind > 3.5 {
        alpha *= 1. - smoothstep(.8, 1., r2);
    }
    alpha *= v.state.z * soft(v.position.xy, v.depth, reach) * smoothstep(.25, .9, v.depth);
    alpha *= 1. - fog(v.depth);
    if alpha < .002 { discard; }
    return vec4f(color * alpha, alpha);
}

@fragment
fn soot(v: Particle) -> @location(0) vec4f {
    let age = v.state.x;
    let seed = v.state.y;
    let kind = v.state.w;
    let q = v.uv * 2. - 1.;
    let r2 = dot(q, q);
    var color: vec3f;
    var alpha: f32;
    if kind < .5 {
        let p = q * (1.2 + .3 * age) + vec2f(seed * 37., seed * 11. - v.look.z * .1);
        let n = billows(p * 1.55);
        let density = 1. - r2 + (n.x - .47) * 1.3 - age * .25;
        alpha = smoothstep(0., .45, density) * smoothstep(0., .07, age) * pow(1. - age, 1.2);
        let normal = normalize(vec3f(q * 1.05 - n.yz * .28, sqrt(max(1. - r2, 0.)) + .3));
        let lit = dot(normal, v.sun) * .5 + .5;
        let base = mix(vec3f(.06, .058, .056), vec3f(.54, .535, .525), clamp(v.look.x + age * .35, 0., 1.));
        color = base * (camera.ambient.rgb * (.8 + .35 * n.x) + camera.sunlight.rgb * (.1 + 1.05 * lit * lit));
        color *= mix(.72, 1.12, smoothstep(.15, .85, n.x));
        // The fire briefly lights the underside of young smoke.
        color += vec3f(1., .36, .07) * v.look.y * exp(-age * 10.)
            * (1. - smoothstep(-.9, .35, q.y)) * smoothstep(0., .5, density);
        alpha *= (1. - smoothstep(.8, 1., r2)) * soft(v.position.xy, v.depth, .45);
    } else if kind < 1.5 {
        let n = noise(q * 2.4 + seed * 50.).x;
        alpha = step(max(abs(q.x), abs(q.y)) + (n - .5) * .7, .72) * (1. - smoothstep(.8, 1., age));
        let glint = pow(max(sin(v.look.w * 1.7 + seed * 30.), 0.), 12.);
        color = vec3f(.1, .1, .11) * (camera.ambient.rgb + camera.sunlight.rgb)
            + camera.sunlight.rgb * glint * .8;
    } else {
        let r = sqrt(r2);
        let angle = atan2(q.y, select(q.x, 1., r2 == 0.));
        let streaks = noise(vec2f(angle * 3.2 + seed * 40., r * 2.)).x;
        let n = noise(q * 3.5 + seed * 19.).x;
        alpha = 1. - smoothstep(.25, 1., r + (streaks - .5) * .5 + (n - .5) * .3);
        alpha *= (1. - smoothstep(.6, 1., age)) * smoothstep(0., .02, age);
        color = mix(vec3f(.03, .028, .026), vec3f(.11, .075, .05),
                    smoothstep(.35, .9, streaks) * smoothstep(.2, .8, r));
    }
    alpha *= v.state.z * smoothstep(.25, .9, v.depth);
    if alpha < .003 { discard; }
    return vec4f(mix(color, camera.fog.rgb, fog(v.depth)), alpha);
}

struct Strand {
    @builtin(position) position: vec4f,
    @location(0) shape: vec4f,  // side, distance along strand, half width, intensity
    @location(1) depth: f32,
}

@vertex
fn ribbon(@location(0) point: vec3f, @location(1) tangent: vec3f, @location(2) shape: vec4f) -> Strand {
    var view = camera.view * vec4f(point, 1.);
    let along = (camera.view * vec4f(tangent, 0.)).xyz;
    let ray = view.xyz * inverseSqrt(max(dot(view.xyz, view.xyz), 1e-10));
    let side = cross(along, ray);
    let length2 = dot(side, side);
    let axis = select(vec3f(1., 0., 0.), side * inverseSqrt(max(length2, 1e-10)), length2 > 1e-10);
    // Keep even distant arcs at least 2.2 pixels wide on either side.
    let pixel = 2. / (max(abs(camera.projection[1].y), 1e-6) * max(camera.fade_resolution.w, 1.));
    let width = max(shape.z, -view.z * pixel * 2.2);
    view += vec4f(axis * shape.x * width, 0.);
    return Strand(project(view), shape, -view.z);
}

@fragment
fn arc(v: Strand) -> @location(0) vec4f {
    let x = v.shape.x;
    let core = exp(-x * x * 26.);
    let glow = exp(-x * x * 3.2) * .55;
    let ends = smoothstep(0., .08, v.shape.y) * (1. - smoothstep(.92, 1., v.shape.y));
    let strength = v.shape.w * ends * smoothstep(.2, .7, v.depth) * (1. - fog(v.depth));
    let color = (core * vec3f(2.3, 2.6, 3.) + glow * vec3f(.22, .48, 1.45)) * strength;
    let alpha = (core + glow) * strength;
    if alpha < .002 { discard; }
    return vec4f(color, alpha);
}
