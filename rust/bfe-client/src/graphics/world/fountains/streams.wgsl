// The outer 28 arcs fall into the lower pool. Ropes, free drops, splash
// events and ripples share the launch and landing functions.
const ROPES = 170.;
const STRANDS = 160.;
const ARCS = 28.;
const BUNDLES = 7.;
const TOP = 6.4;

struct Launch {
    dir: vec2f,
    // Radius, radial speed, height and upward speed at the crown.
    start: vec4f,
}

fn rope_outer(j: f32) -> bool { return j >= ROPES + STRANDS; }

fn rope_start(j: f32, salt: f32, born: f32) -> Launch {
    let n = j * 1.913 + salt;
    let h = hash4(j * 3.17 + salt * 11.);
    let w = .5 + .5 * sin(born * vec4f(.43, .53, .71, .61) + n * vec4f(.9, 1.7, 3.1, 2.3));
    if rope_outer(j) {
        let theta = (j - ROPES - STRANDS + .5 + .6 * (h.x - .5)) / ARCS * TAU + salt
                  + .08 * sin(born * .5 + n);
        return Launch(direction(theta), vec4f(.6 + .4 * w.x, 3.2 + .6 * w.y,
                                             APEX * (.84 + .08 * w.z), .6 + .8 * w.w));
    }
    let bundle = floor(h.x * BUNDLES);
    let reach = .85 + .3 * hash1(bundle * 7.1 + salt);
    let grouped = (bundle + hash1(bundle * 5.3 + salt)) / BUNDLES * TAU + (h.z - .5) * .45;
    let theta = select(h.z * TAU, grouped, h.y < .8) + salt
              + .2 * sin(born * .37 + n * 2.1) + .1 * sin(born * .91 + n * 5.3);
    if j >= ROPES {
        return Launch(direction(theta), vec4f(.35 + .8 * w.x, (.6 + 1.2 * w.y) * reach,
                                             APEX * (.76 + .18 * w.z), .8 * w.w));
    }
    let speed = select((1. + .9 * w.y) * reach, .25 + .4 * w.y, h.w <= .4);
    return Launch(direction(theta), vec4f(.3 + .7 * w.x, speed, APEX * (.84 + .12 * w.z), .3 + .6 * w.w));
}

fn rope_at(launch: Launch, age: f32) -> vec3f {
    let a = launch.start;
    return horizontal(launch.dir * (a.x + a.y * age), a.z + a.w * age - .5 * G * age * age)
         + WIND * .3 * age * age;
}

fn rope_landing(launch: Launch, level: f32) -> vec3f {
    let a = launch.start;
    return rope_at(launch, (a.w + sqrt(a.w * a.w + 2. * G * max(a.z - level, 0.))) / G);
}

fn rope_look(j: f32, salt: f32) -> vec4f {
    let h = hash4(j * 5.11 + salt * 7.3 + 3.);
    if rope_outer(j) {
        return vec4f(.012 + .012 * h.x, .7 + .3 * h.y, .55 + .35 * h.z, .45 + .4 * h.w);
    }
    if j < ROPES {
        return vec4f(.011 * exp(1.5 * h.x), .6 + .4 * h.y, .3 + .6 * h.z, .4 + .6 * h.w);
    }
    return vec4f(.004 + .008 * h.x, .5 + .4 * h.y, .15 + .45 * h.z, .25 + .45 * h.w);
}

struct Ribbon {
    @builtin(position) position: vec4f,
    @location(0) world: vec3f,
    @location(1) side: vec3f,
    @location(2) along: vec3f,
    @location(3) flow: vec3f,
    @location(4) look: vec4f,
    @location(5) section: vec4f, // across, half width, speed, fall
    @location(6) light: vec4f,   // illumination, coverage, depth, pool level
    @location(7) pixel: f32,
}

@vertex
fn rope_vertex(@location(0) strip: vec2f, @location(1) seed: vec4f) -> Ribbon {
    let i = u32(seed.w) % 5u;
    let source = water.sources[i].xyz;
    let salt = water.levels[i].z * 2.17;
    let j = seed.x;
    let pool = select(water.levels[i].x, water.levels[i].y, rope_outer(j));
    let now = rope_start(j, salt, water.clocks.x);
    if (dot(now.dir, camera.eye_time.xz - source.xz) >= 0.) != (seed.w >= 5.) {
        var hidden: Ribbon;
        hidden.position = vec4f(2., 2., 2., 1.);
        return hidden;
    }
    let age = 1.45 * pow(strip.x, 1.5);
    let born = water.clocks.x - age;
    let launch = rope_start(j, salt, born);
    let p = rope_at(launch, age);
    let prior = rope_at(rope_start(j, salt, born - .01), age + .01);
    let along = normal_or(prior - p, vec3f(0., -1., 0.));
    let center = source + p;
    let across = normal_or(cross(along, eye_ray(center)), vec3f(1., 0., 0.));
    let pixel = pixel_width(center);
    let look = rope_look(j, salt);
    let radius = max(2.4 * look.x, pixel);
    let world = center + across * strip.y * radius;
    let start = launch.start;
    let speed = length(horizontal(launch.dir * start.y, start.w - G * age) + WIND * .6 * age);
    let fall = clamp((start.z - p.y) / max(start.z - (pool - source.y), 1.), 0., 1.);
    let view = camera.view * vec4f(world, 1.);
    let light = vec4f(plume_light(world - source), smoothstep(0., .05, age), -view.z, pool);
    return Ribbon(project(view), world, across, along, vec3f(born, j, salt), look,
                  vec4f(strip.y, radius, speed, fall), light, pixel);
}

@fragment
fn rope(v: Ribbon) -> @location(0) vec4f {
    let time = water.clocks.x;
    let f = v.flow.x;
    let j = v.flow.y;
    let salt = v.flow.z + j * 1.7;
    let speed = v.section.z;
    let fall = v.section.w;
    let px = max(v.pixel, 1e-6);
    let r = v.look.x * sqrt(1.5 / max(speed, 1.5)) * (.8 + .4 * noise1(f * 4. + salt));
    let across = v.section.x * v.section.y + .5 * r * (noise1(f * 17. - time * 1.7 + salt * 5.3) - .5);
    // Instability breaks a stream into traveling beads. Integrate their
    // coverage over the pixel and the original 1/60 second exposure.
    let breakup = smoothstep(v.look.z, v.look.z + .25, fall);
    let period = .75 * v.look.x;
    let w = f / period + hash1(j * 3.3 + salt);
    let cell = floor(w);
    let u = w - cell - .5;
    let along = u * period * speed;
    let rb = min(1.9 * r * (.6 + .8 * hash1(cell * 1.37 + salt)), .009)
           * smoothstep(0., .35, breakup) * step(.15, hash1(cell * 2.9 + salt * 1.3));
    let extent = max(rb + speed / 120., 1e-5);
    let stream = r * (1. + .7 * breakup * cos(TAU * u)) * (1. - smoothstep(.55, .95, breakup));
    let in_stream = clamp((min(across + .5 * px, stream) - max(across - .5 * px, -stream)) / px, 0., 1.);
    var in_drop = 0.;
    if rb > 1e-5 {
        let e = length(vec2f(along / extent, across / rb));
        in_drop = (1. - smoothstep(1. - .5 * px / rb, 1. + .5 * px / rb, e)) * min(1., 2. * rb / px);
    }
    let uv = screen_uv(v.position.xy);
    var cover = max(in_stream, in_drop) * v.light.y * v.look.y;
    cover *= smoothstep(v.light.w - .05, v.light.w + .25, v.world.y) * softly(uv, v.light.z, .3);
    if cover < .002 { discard; }
    let drop = in_drop > in_stream;
    let nx = clamp(across / max(select(stream, rb, drop), 1e-5), -1., 1.);
    let ny = select(0., clamp(along / extent, -1., 1.), drop);
    let eye = eye_ray(v.world);
    let n = normalize(v.side * nx + v.along * ny * .6 + eye * sqrt(max(1. - nx * nx - ny * ny * .36, .04)));
    var air = clamp(v.look.w * (.55 + .8 * noise1(f * 6. + salt * 2.1))
                  + .7 * (1. - smoothstep(0., .2, fall)), 0., 1.);
    if drop { air *= .35; }
    air = max(air, .55 * smoothstep(.015, .06, px));
    let ripple = (v.side * (noise1(f * 140. + across / max(r, .001) + salt) - .5)
                + v.along * (noise1(f * 97. + salt * 3.) - .5)) * 2.6;
    let color = flowing(uv, n, eye, v.light.x, air, sqrt(max(1. - nx * nx, 0.)), cover, .04, 2., ripple);
    let g = vec2f(f / .035, (v.section.x + 1.) * 2.);
    let gi = floor(g);
    let gp = (fract(g) - .5) * vec2f(.035 * speed, .5 * v.section.y) / px;
    let chance = (.04 + .08 * forward_scatter(eye)) * square(v.light.x);
    let glint = step(1. - chance, hash1(gi.x * 7.13 + gi.y * 1.7 + floor(time * 14. + hash1(gi.x) * 3.) * .37 + salt));
    let flash = sun_color() * 2.5 * glint * (1. - smoothstep(.4, 1.2, length(gp))) * min(cover * 3., 1.);
    return vec4f(color.rgb + flash, color.a);
}

struct Sheet {
    @builtin(position) position: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) down: vec3f,
    @location(3) flow: vec2f,
    @location(4) progress: f32,
    @location(5) lit: f32,
    @location(6) depth: f32,
}

@vertex
fn film_vertex(@location(0) mesh: vec3f, @builtin(instance_index) id: u32) -> Sheet {
    let i = id % 5u;
    let origin = water.sources[i].xyz;
    let radial = direction((mesh.x + .5) * TAU / SIDES);
    if (dot(radial, camera.eye_time.xz - origin.xz) >= 0.) != (id >= 5u) {
        var hidden: Sheet;
        hidden.position = vec4f(2., 2., 2., 1.);
        return hidden;
    }
    let top = water.levels[i].x - .01 - origin.y;
    let bottom = water.levels[i].y - origin.y;
    let a = mesh.x * TAU / SIDES;
    let along = mix(direction(a), direction(a + TAU / SIDES), mesh.y) * mix(LIP, FOOT, mesh.z);
    let run = (FOOT - LIP) * cos(.5 * TAU / SIDES);
    let drop = top - bottom;
    let n = normalize(horizontal(radial * drop, run));
    let down = normalize(horizontal(radial * run, -drop));
    let local = horizontal(along, mix(top, bottom, mesh.z)) + n * .018;
    let slope = length(vec2f(run, drop));
    let accel = G * drop / slope * .6;
    // Rationalized for a shallow face.
    let elapsed = 2. * mesh.z * slope / (sqrt(max(.25 + 2. * accel * mesh.z * slope, 0.)) + .5);
    let world = origin + local;
    let view = camera.view * vec4f(world, 1.);
    let flow = vec2f((mesh.x + mesh.y) * LIP * TAU / SIDES, water.clocks.x - elapsed);
    return Sheet(project(view), world, n, down, flow, mesh.z, plume_light(local), -view.z);
}

@fragment
fn film(v: Sheet) -> @location(0) vec4f {
    let u = v.flow.x;
    let born = v.flow.y;
    let s = v.progress;
    let a = noise3(vec3f(u * 9., born * 1.5, 0.));
    let b = noise3(vec3f(u * 26. + 3., born * 3., 5.));
    let c = noise3(vec3f(u * 60., born * 6. - water.clocks.x * .5, 9.));
    let across = normalize(cross(v.normal, v.down));
    let curl = 1. - smoothstep(0., .14, s);
    let n = normalize(mix(v.normal + v.down * (a - .5) * .5 + across * (b - .5) * .6,
                          vec3f(0., 1., 0.) + v.normal * .4, curl));
    var cover = mix(.9, .55 + .45 * smoothstep(.35, .6, .6 * a + .4 * b), smoothstep(.2, .8, s));
    let air = clamp(.05 + .35 * smoothstep(.7, .9, b * .6 + c * .4) * smoothstep(.2, .7, s)
                  + .9 * smoothstep(.7, .95, s) * (.6 + .4 * a), 0., 1.);
    let ripple = (across * (c - .5) * 1.6 + v.down * (b - .5) * .6) * 1.4;
    let uv = screen_uv(v.position.xy);
    cover *= softly(uv, v.depth, .006) * (1. - smoothstep(.96, 1., s));
    if cover < .002 { discard; }
    return flowing(uv, n, eye_ray(v.world), v.lit, air, .4, cover, .025, 1., ripple);
}

struct Column {
    @builtin(position) position: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) flow: vec3f,
    @location(3) height: vec2f,
    @location(4) alpha: f32,
    @location(5) lit: f32,
    @location(6) part: f32,
    @location(7) depth: f32,
}

@vertex
fn column_vertex(@location(0) sweep: vec3f, @builtin(instance_index) i: u32) -> Column {
    let origin = water.sources[i];
    let turn = sweep.z * TAU;
    let level = water.levels[i].x - origin.y;
    let around = direction(turn);
    let time = water.clocks.x;
    var local: vec3f;
    var normal: vec3f;
    var flow: vec3f;
    var y: f32;
    if sweep.x < .5 {
        let launch = sqrt(2. * G * APEX);
        y = mix(level, TOP, sweep.y);
        let radius = .1 + .06 * y + .01 * sin(turn * 3. + y * 1.7);
        local = horizontal(around * radius, y);
        normal = horizontal(around, -.05);
        flow = vec3f(around, time - (launch - sqrt(max(launch * launch - 2. * G * y, 0.))) / G);
    } else {
        let t = sweep.y;
        let heave = .05 * sin(time * 5.3 + turn * 3.) + .04 * sin(time * 7.9 - turn * 5. + t * 4.);
        local = horizontal(around * mix(.95, .12, t), level + (.18 + heave) * sin(t * 1.5708));
        normal = horizontal(around * cos(t * 1.5708), 1.);
        flow = vec3f(local.xz * 3., time * 1.6);
        y = t;
    }
    let world = origin.xyz + local;
    let view = camera.view * vec4f(world, 1.);
    return Column(project(view), world, normalize(normal), flow, vec2f(y, local.y - level),
                  origin.w, plume_light(local), sweep.x, -view.z);
}

@fragment
fn column(v: Column) -> @location(0) vec4f {
    let eye = eye_ray(v.world);
    let axis = normalize(v.normal);
    let facing = abs(dot(axis, eye));
    var air: f32;
    var cover: f32;
    var n: vec3f;
    if v.part < .5 {
        // A long streak riding up the jet, a shorter layer sliding over
        // it, and the fine bubbles moving between the two.
        let a = noise3(vec3f(v.flow.xy * 6., v.flow.z * 9.));
        let b = noise3(vec3f(v.flow.xy * 17. + 3., v.flow.z * 5. - water.clocks.x * 1.3));
        let c = noise3(vec3f(v.flow.xy * 34. + 7., v.flow.z * 23.));
        let tangent = normalize(cross(vec3f(0., 1., 0.), axis) + vec3f(.0001, 0., 0.));
        n = normalize(axis + tangent * (b - .5) * .9 + vec3f(0., c - .5, 0.) * .7);
        air = smoothstep(.15, .9, v.height.y + (a - .5) * .5) * (.85 + .15 * c);
        cover = smoothstep(.02, .3, facing + (a - .5) * .4);
        cover *= mix(1., smoothstep(.15, .5, .6 * a + .4 * b), .5 * air);
        cover *= (1. - smoothstep(.6 * TOP, TOP, v.height.x + (b - .5) * 1.2)) * .95;
    } else {
        let a = noise3(v.flow);
        let b = noise3(v.flow * 2.3 + 7.);
        let c = noise3(v.flow * 5.1 + 3.);
        n = normalize(axis + vec3f(a - .5, 0., b - .5) * 1.2 + vec3f(c - .5, 0., a - .5) * .6);
        air = .55 + .45 * smoothstep(.3, .7, b * .6 + c * .4);
        cover = smoothstep(0., .5, v.height.x) * .7 * smoothstep(.45, .8, a * .5 + b * .3 + c * .2);
    }
    let uv = screen_uv(v.position.xy);
    cover *= v.alpha * softly(uv, v.depth, .15);
    if cover < .002 { discard; }
    return flowing(uv, n, eye, max(v.lit, .8), air, facing, cover, .06, 1.2, vec3f(0.));
}
