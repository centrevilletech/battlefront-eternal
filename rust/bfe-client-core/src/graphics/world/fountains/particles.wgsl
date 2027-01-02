// The ten groups share the renderer's cold seeds. Each eight-part impact
// uses one landing time and location, including its crown and droplets.
const MIST = 0u;
const FROTH = 1u;
const SKIRT = 2u;
const SPRAY = 3u;
const SPLASH = 4u;
const DROP = 5u;
const CLUMP = 6u;
const CORE = 7u;
const RING = 8u;
const FOAM = 9u;
const LIVES = array<f32, 10>(6., 1.7, 1.8, 1.45, .5, 1.4, 2.45, .7, 1.1, 3.4);

const ALONG = 0u;
const EYE = 1u;
const UPRIGHT = 2u;
const FLAT = 3u;

fn pick(u: f32, share: f32) -> f32 {
    if u < share { return ROPES + STRANDS + floor(u / share * ARCS); }
    return floor((u - share) / (1. - share) * (ROPES + STRANDS));
}

struct Particle {
    p: vec3f,
    velocity: vec3f,
    shape: vec3f,
    size: vec2f,
    trail: f32,
    cap: f32,
    coverage: f32,
    erode: f32,
    air: f32,
    glint: f32,
    spin: f32,
    born: f32,
    facing: u32,
    drop: bool,
    cell: vec4f,
    pool: f32,
}

fn evaluate(seed: vec3f, kind: u32, salt: f32, level: f32, low: f32) -> Particle {
    let time = water.clocks.x;
    let life = LIVES[kind];
    let clock = time + fract(seed.y + salt) * life;
    let cycle = floor(clock / life);
    let age = max(clock - cycle * life, 0.);
    let t = clamp(age / life, 0., 1.);
    let event = select(seed.z, floor(seed.z), kind == SPLASH);
    let r = hash4(event * 97.13 + cycle * 3.71 + salt);
    let s = hash4(seed.z * 41.7 + cycle * 1.93 + 17.3 + salt);
    let dir = direction(r.x * TAU);
    let mass = vec4f(step(.5, s.x) * .5, 0., .5, 1.);
    let launch = sqrt(2. * G * APEX);
    var v: Particle;
    v.facing = ALONG;
    v.shape = vec3f(0., 1., 0.);
    v.pool = level;

    if kind == CORE {
        let up = launch * (.95 + .06 * r.y);
        let lateral = .2 * r.z;
        let d = .08 + .03 * r.w + lateral * age;
        v.p = horizontal(dir * d, up * age - .5 * G * age * age);
        v.velocity = horizontal(dir * lateral, up - G * age);
        v.size = vec2f(.025 + .02 * s.y, 0.);
        v.trail = 1. / 25.;
        v.cap = .35;
        v.coverage = .75 * smoothstep(0., .04, age) * (1. - smoothstep(.5 * life, life, age));
        v.air = .3 + .6 * smoothstep(level + .2, level + 1.2, v.p.y);
        v.born = time - age;
        v.glint = 1.;
    } else if kind == CLUMP {
        let up = launch * (.86 + .13 * r.y);
        let lateral = .6 * pow(r.z, 1.5);
        let apex = up / G;
        let rise = age / apex;
        let d = .06 * r.w + lateral * (1. - exp(-1.3 * age)) / 1.3
              + (.4 + .6 * s.w) * max(age - .5 * apex, 0.);
        v.p = horizontal(dir * d, up * age - .5 * G * age * age) + WIND * max(age - .5 * apex, 0.) * .3;
        v.velocity = vec3f(0., up - G * age, 0.);
        v.size = vec2f(mix(.1, .5, smoothstep(0., 1., rise)) * (1. + .3 * smoothstep(1., 1.6, rise)) * (.75 + .5 * s.y));
        v.facing = EYE;
        v.spin = (s.z - .5) * .6;
        v.trail = .04;
        v.cap = .25;
        v.coverage = mix(.45, .7, smoothstep(.6, 1., rise)) * smoothstep(0., .05, age)
                   * smoothstep(.1, .35, rise) * (1. - smoothstep(1.1, 1.6, rise));
        v.erode = .1 + .25 * smoothstep(.7, 1.2, rise);
        v.air = .95;
        v.cell = mass;
    } else if kind == DROP {
        if r.y < .65 {
            // Detach from a falling stream and carry its velocity.
            let j = pick(s.x, .15);
            let a = .05 + .75 * s.y;
            if rope_outer(j) { v.pool = low; }
            let rope = rope_start(j, salt, time - age - a);
            v.velocity = horizontal(rope.dir * rope.start.y, rope.start.w - G * a)
                       + horizontal(dir * (.3 + .9 * r.z), .2 + .8 * r.w);
            v.p = rope_at(rope, a) + v.velocity * age;
        } else {
            let lateral = .6 + 1.6 * r.w;
            let up = .5 + 1.5 * r.z;
            v.p = horizontal(dir * (.2 + lateral * age), APEX * .88 + up * age);
            v.velocity = horizontal(dir * lateral, up);
        }
        v.p.y -= .5 * G * age * age;
        v.velocity.y -= G * age;
        v.size = vec2f(.0025 + .0035 * s.z, 0.);
        v.trail = 1. / 60.;
        v.cap = .07;
        v.coverage = smoothstep(0., .08, age);
        v.drop = true;
        v.glint = step(.5, s.w) * pow(.5 + .5 * sin(time * (7. + 9. * s.z) + s.w * 40.), 10.);
    } else if kind == SPRAY {
        let rope = rope_start(floor(s.x * ROPES), salt, time - age);
        v.p = rope_at(rope, age) + horizontal(rope.dir * (.1 + .3 * r.z) * age, 1.2 * r.w * age * age);
        v.velocity = horizontal(rope.dir * rope.start.y, rope.start.w - G * age);
        v.size = vec2f(mix(.06, .2, t) * (.8 + .4 * s.y), 0.);
        v.trail = .1;
        v.cap = .7;
        v.coverage = .22 * smoothstep(0., .17, t) * (1. - smoothstep(.65, 1., t));
        v.shape = normalize(horizontal(v.p.xz, .25));
        v.cell = mass;
    } else if kind == FROTH {
        let d = .2 + 1.2 * r.y + (.3 + r.z) * age;
        v.p = horizontal(dir * d, APEX * (.74 + .24 * s.x) + .6 * r.w * age - .9 * age * age) + WIND * age * .4;
        v.size = vec2f(mix(.35, 1., t) * (.7 + .6 * s.y));
        v.facing = EYE;
        v.spin = s.z * TAU + age * .3;
        v.coverage = .34 * pow(sin(3.14159 * t), 1.2);
        v.shape = normalize(horizontal(v.p.xz, (v.p.y - APEX * .75) * .9));
        v.cell = mass;
    } else if kind == MIST {
        let d = 1. + 3.5 * r.z;
        v.p = horizontal(dir * d, select(level, low, d > LIP) + .3 + .6 * r.w + .08 * age) + WIND * age * .8;
        v.size = vec2f(mix(.9, 1.7, t) * (.8 + .4 * s.y));
        v.facing = EYE;
        v.spin = s.z * TAU + age * .1;
        v.coverage = .07 * pow(sin(3.14159 * t), 1.5);
        v.shape = normalize(horizontal(v.p.xz, .6));
        v.cell = mass;
    } else {
        let j = select(pick(r.y, select(.3, .45, kind == FOAM)), pick(s.x, .25), kind == SKIRT);
        let outer = rope_outer(j);
        if outer { v.pool = low; }
        let rope = rope_start(j, salt, time - age - 1.25);
        let at = rope_landing(rope, v.pool);
        if kind == SKIRT {
            let up = .5 + .9 * r.w;
            let drift = rope.dir * (.15 + .5 * r.z) * age;
            v.p = horizontal(at.xz + drift, v.pool + .05 + max(up * age - .5 * age * age, 0.)) + WIND * age * .3;
            v.size = vec2f(mix(.15, .55, t) * (.7 + .6 * s.y));
            v.facing = EYE;
            v.spin = s.z * TAU;
            v.coverage = .24 * pow(sin(3.14159 * t), 1.2);
            v.shape = normalize(horizontal(v.p.xz, .7));
            v.cell = mass;
        } else if kind == RING {
            let radius = .04 + .5 * pow(t, .6);
            v.p = horizontal(at.xz, v.pool + .01);
            v.size = vec2f(radius + .08);
            v.facing = FLAT;
            v.erode = radius / v.size.x;
            v.air = (.025 + .035 * t) / v.size.x;
            v.coverage = square(1. - t) * .9;
        } else if kind == FOAM {
            let initial = select(at.xz, rope.dir * FOOT * (.94 + .04 * s.y), outer && s.x < .5);
            let radial = normalize(initial + vec2f(1e-4, 0.));
            let limit = select(LIP - .15, 6.2, outer);
            let reach = min(length(initial) + (.12 + .25 * r.z) * age, limit);
            v.p = horizontal(radial * reach, v.pool + .012);
            v.size = vec2f(mix(.12, .45, sqrt(t)) * (.7 + .6 * s.y));
            v.facing = FLAT;
            v.spin = s.z * TAU + age * (s.w - .5) * .4;
            v.erode = .15 + .6 * t;
            v.coverage = .9 * smoothstep(0., .08, t) * (1. - smoothstep(.6, 1., t))
                       * (1. - smoothstep(limit - .15, limit, reach));
        } else {
            let part = u32(fract(seed.z) * 8. + .5);
            if part == 0u {
                let width = (.04 + .06 * r.z) * (.5 + t);
                let height = (.05 + .09 * r.w) * sin(3.14159 * min(t * 1.4, 1.));
                v.p = horizontal(at.xz, v.pool + .5 * height);
                v.size = vec2f(width, .5 * height);
                v.facing = UPRIGHT;
                v.coverage = .8 * step(.005, height);
                v.erode = t;
                v.air = .25;
                v.cell = vec4f(0., 0., -1., 0.);
            } else if part == 1u {
                let rise = 1. + r.w;
                let a = max(age - .12, 0.);
                let h = max(rise * a - .5 * G * a * a, 0.);
                v.p = horizontal(at.xz, v.pool + .5 * h);
                v.velocity = vec3f(0., 1., 0.);
                v.size = vec2f(.005 + .004 * r.z, .5 * h);
                v.coverage = .8 * step(.01, h);
                v.glint = .6;
            } else if part == 2u {
                v.p = horizontal(at.xz, v.pool + .04 + .12 * sin(3.14159 * t));
                v.size = vec2f(mix(.06, .22, sqrt(t)) * (.8 + .5 * r.z));
                v.facing = EYE;
                v.spin = s.w * TAU;
                v.coverage = .6 * smoothstep(0., .1, t) * (1. - smoothstep(.4, 1., t));
                v.erode = .25 + .4 * t;
                v.air = .9;
                v.cell = mass;
            } else {
                let a = (f32(part) - 3.) / 5. * TAU + r.z * TAU + (s.x - .5) * .8;
                let up = 1.3 + s.y;
                let speed = .3 + .4 * s.z;
                v.p = horizontal(at.xz + direction(a) * (.04 + speed * age), v.pool + up * age - .5 * G * age * age);
                v.velocity = horizontal(direction(a) * speed, up - G * age);
                v.size = vec2f(.003 + .003 * s.w, 0.);
                v.trail = 1. / 60.;
                v.cap = .05;
                v.coverage = step(v.pool, v.p.y);
                v.drop = true;
                v.glint = step(.4, s.x) * .9;
            }
        }
    }
    return v;
}

struct Billboard {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) cell: vec4f,
    @location(2) @interpolate(flat) look: vec4f,
    @location(3) flow: vec2f,
    @location(4) world: vec3f,
    @location(5) @interpolate(flat) side: vec3f,
    @location(6) @interpolate(flat) up: vec3f,
    @location(7) tint: vec3f,
    @location(8) light: vec2f,
    @location(9) level: f32,
    @location(10) depth: f32,
}

@vertex
fn particle_vertex(@location(0) seed: vec4f, @builtin(vertex_index) id: u32) -> Billboard {
    let i = u32(seed.w) % 5u;
    let source = water.sources[i];
    let kind = u32(seed.x);
    let levels = water.levels[i];
    let salt = levels.z * 2.17;
    let v = evaluate(seed.xyz, kind, salt, levels.x - source.y, levels.y - source.y);
    let near_side = dot(v.p.xz, camera.eye_time.xz - source.xz) >= 0.;
    if v.coverage <= 0. || (kind < RING && near_side != (seed.w >= 5.)) {
        var hidden: Billboard;
        hidden.position = vec4f(2., 2., 2., 1.);
        return hidden;
    }
    let center = source.xyz + v.p;
    let eye = eye_ray(center);
    let axes = transpose(camera.view);
    let right = axes[0].xyz;
    let up = axes[1].xyz;
    let pixel = pixel_width(center);
    var extent = vec2f(v.size.x, select(v.size.x, v.size.y, v.size.y > 0.));
    var x: vec3f;
    var y: vec3f;
    var seen = 0.;
    if v.facing == ALONG {
        let across = v.velocity - dot(v.velocity, eye) * eye;
        seen = length(across);
        y = select(up, across / max(seen, 1e-4), seen > 1e-4);
        x = normal_or(cross(y, eye), right);
        extent.y += min(.5 * v.trail * seen, v.cap);
    } else if v.facing == UPRIGHT {
        y = vec3f(0., 1., 0.);
        x = normalize(cross(y, eye) + vec3f(1e-5, 0., 0.));
    } else if v.facing == FLAT {
        x = horizontal(direction(v.spin), 0.);
        y = vec3f(-sin(v.spin), 0., cos(v.spin));
    } else {
        x = right * cos(v.spin) + up * sin(v.spin);
        y = up * cos(v.spin) - right * sin(v.spin);
        extent.y += min(.5 * v.trail * abs(v.velocity.y), v.cap);
    }
    var shown = max(extent, vec2f(.7 * pixel));
    if v.drop { shown = min(shown, vec2f(1.5, 9.) * pixel); }
    let area = min(1., extent.x * extent.y / (shown.x * shown.y));
    // Strip order 1, 2, 0, 3 retains the corner quad's original diagonal.
    let uv = vec2f(1. - f32(id >> 1u), f32(id & 1u));
    let corner = uv * 2. - 1.;
    let world = center + x * corner.x * shown.x + y * corner.y * shown.y;
    let view = camera.view * vec4f(world, 1.);
    let look = vec4f(v.coverage * area * source.w, select(v.erode, area, v.drop), v.air, seed.x);
    let flow = vec2f(v.born - corner.y * shown.y / max(seen, .001), salt + seed.z * 13.);
    let lit = plume_light(world - source.xyz);
    let tint = select(spray_light(v.shape, eye, lit), sky_above(), kind == RING);
    return Billboard(project(view), uv, v.cell, look, flow, world, x, y, tint,
                     vec2f(lit, v.glint), v.pool + source.y, -view.z);
}

struct Bead {
    normal: vec3f,
    cover: f32,
    thickness: f32,
}

fn splash_crown(v: Billboard, x: f32) -> Bead {
    let y = v.uv.y;
    let width = .45 + .5 * y;
    let top = .72 + .12 * sin(x * 11. + v.flow.y) + .08 * sin(x * 27. + v.flow.y * 2.3);
    let sheet = (1. - smoothstep(width - .1, width, abs(x))) * (1. - smoothstep(top - .06, top, y));
    let rim = exp(-square((abs(x) - width + .08) / .08));
    let k = floor((x + 1.) * 5.);
    let offset = vec2f((x - (k + .5) / 5. + 1.) * 1.2, y - top - .15 * v.look.y);
    let bead = 1. - smoothstep(.05, .09, length(offset));
    let n = vec3f(clamp(x / width, -1., 1.) * .8, .2, .6);
    return Bead(n, max(sheet * (.2 + .8 * rim), bead), .3);
}

fn streak(v: Billboard, q: vec2f) -> Bead {
    let n1 = noise1(v.flow.x * 9. + v.flow.y);
    let n2 = noise1(v.flow.x * 23. - water.clocks.x * 3.1 + v.flow.y * 1.7);
    let width = mix(.55, .95, n1);
    let x = q.x + .15 * (n2 - .5);
    let cover = (1. - smoothstep(width * .55, width, abs(x))) * (1. - smoothstep(.6, 1., abs(q.y)));
    let nx = clamp(x / width, -1., 1.);
    let n = vec3f(nx * .85, .3 * (n2 - .5), sqrt(max(1. - nx * nx * .72, 0.)));
    return Bead(n, cover, 1. - abs(nx));
}

@fragment
fn particle(v: Billboard) -> @location(0) vec4f {
    let kind = u32(v.look.w);
    let q = v.uv * 2. - 1.;
    let uv = screen_uv(v.position.xy);
    let dx = dpdx(v.uv);
    let dy = dpdy(v.uv);
    var alpha = v.look.x;
    if kind == RING {
        let band = length(q) - v.look.y;
        let crest = exp(-square(band / v.look.z));
        let trough = exp(-square((band + 1.8 * v.look.z) / v.look.z));
        alpha *= softly(uv, v.depth, .02);
        let a = alpha * (.5 * crest + .06 * trough);
        if a < .002 { discard; }
        return vec4f(v.tint * alpha * .5 * crest, a);
    }
    if kind == FOAM {
        var lace: f32;
        if water.clocks.w > .5 {
            let scale = exp2(camera.sample_offset.z);
            lace = textureSampleGrad(foam_map, repeating, v.uv, dx * scale, dy * scale).a;
        } else {
            let cell = vec2f(.5, 1.);
            lace = textureSampleGrad(atlas, clamped, v.uv * cell, dx * cell, dy * cell).a;
        }
        let a = alpha * smoothstep(v.look.y, v.look.y + .25, lace)
              * (1. - smoothstep(.55, 1., length(q))) * softly(uv, v.depth, .02);
        if a < .002 { discard; }
        return vec4f(v.tint * a, a);
    }
    if kind == SPLASH {
        alpha *= smoothstep(v.level - .03, v.level + .01, v.world.y);
    } else {
        alpha *= smoothstep(v.level - .05, v.level + .3, v.world.y);
    }
    var bead: Bead;
    if v.cell.z < -.5 {
        bead = splash_crown(v, q.x);
    } else if kind == CORE {
        bead = streak(v, q);
    } else if v.cell.z < .01 {
        let r2 = dot(q, q);
        if r2 > 1. { discard; }
        let z = sqrt(max(1. - r2, 0.));
        bead = Bead(vec3f(q, z), 1. - smoothstep(.3, 1., r2), z);
    } else {
        let cell = v.cell.zw;
        let t = textureSampleGrad(atlas, clamped, v.cell.xy + v.uv * cell, dx * cell, dy * cell);
        let xy = (t.rg * 2. - 1.) * .5;
        let n = vec3f(xy, sqrt(max(1. - dot(xy, xy), 0.)));
        bead = Bead(n, smoothstep(v.look.y, v.look.y + .4, t.a), t.b);
    }
    alpha *= bead.cover * softly(uv, v.depth, select(.3, .05, kind == SPLASH));
    if alpha < .002 { discard; }
    let eye = eye_ray(v.world);
    let n = normal_or(v.side * bead.normal.x + v.up * bead.normal.y + eye * bead.normal.z, eye);
    if v.cell.z > -.5 && v.cell.z < .01 && kind != CORE {
        let glint = v.light.y * v.light.x * bead.thickness;
        let a = alpha * .25;
        let light = sun_color() * 2.5 * glint * (.6 + .4 * forward_scatter(eye))
                  * alpha * min(1. / max(v.look.y, .001), 6.);
        return vec4f(sky_reflect(reflect(-eye, n)) * a + min(light, vec3f(1.)), a);
    }
    return flowing(uv, n, eye, v.light.x, v.look.z, bead.thickness, alpha, .04, 2., vec3f(0.));
}
