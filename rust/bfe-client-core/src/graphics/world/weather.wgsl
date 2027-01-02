// The same collision heights, flake cells, swept drops and impacts used by
// the battlefield's snow, rain, rain-sheets and rain-impacts effects.
struct Conditions {
    // Cell width, cover resolution, flakes per box (0 for rain), flake size.
    grid: vec4f,
    tint: vec4f,
    eye_time: vec4f,
    motion_range: vec4f,
    wind_speed: vec4f,
    // Width, length and the two end opacities.
    streak: vec4f,
    // Sheet segments, falling drops, mist billboards, impact instances.
    counts: vec4f,
    // Radii of the three concentric sheets and their strength.
    sheets: vec4f,
    // Enhanced rain, sheet speed, impact time.
    settings: vec4f,
    rows: array<vec4f>,
}
@group(1) @binding(0) var depth: texture_depth_2d;
@group(2) @binding(0) var<storage, read> weather: Conditions;
@group(2) @binding(1) var tiled: sampler;
@group(2) @binding(2) var image: texture_2d<f32>;

const SNOW = 0u;
const RAIN = 1u;
const MIST = 2u;
const SHEET = 3u;
const IMPACT = 4u;

struct Quad {
    @builtin(position) position: vec4f,
    @location(0) world: vec3f,
    @location(1) uv: vec2f,
    // Opacity or age, glint / layer / droplet flag, view depth, soft fade.
    @location(2) params: vec4f,
    @location(3) @interpolate(flat) kind: u32,
}

// Collision samples are a toroidal grid addressed in world coordinates.
// floor implements positive modulo on the negative side of both axes.
fn roof(world: vec2f) -> f32 {
    let cell = floor(world / weather.grid.x);
    let size = weather.grid.y;
    let tile = vec2u(cell - floor(cell / size) * size);
    let i = tile.y * u32(size) + tile.x;
    return weather.rows[i / 4u][i % 4u];
}

fn project(view: vec4f) -> vec4f {
    let p = camera.projection * view;
    return vec4f(p.xy + camera.sample_offset.xy * p.w, (p.z + p.w) * .5, p.w);
}

fn flake(i: u32, start: u32, corner: vec2f, uv: vec2f) -> Quad {
    let count = u32(weather.grid.z);
    let at = weather.rows[start + i % count];
    let state = weather.rows[start + count + i % count];
    let turn = state.x * 6.2831853;
    let motion = state.yzw;
    let cell = weather.rows[start + 2u * count + i / count];
    let center = cell.xyz + (at.xyz - .5) * 5.;
    if dot(motion, motion) >= 1e-6 {
        // A raindrop: a streak along its motion relative to the eye, running back from the drop.
        let along = (camera.view * vec4f(motion, 0.)).xyz;
        let side = along.xy * inverseSqrt(max(dot(along.xy, along.xy), 1e-8));
        let back = .5 - .5 * corner.y;
        let across = vec4f(vec2f(-side.y, side.x) * corner.x * weather.grid.w, 0., 0.);
        let view = camera.view * vec4f(center, 1.) + across - vec4f(along * back, 0.);
        let world = center - motion * back + (transpose(camera.view) * across).xyz;
        return Quad(project(view), world, uv, vec4f(at.w * cell.w, 1., -view.z, .05), SNOW);
    }
    let rotated = corner * cos(turn) + vec2f(-corner.y, corner.x) * sin(turn);
    let offset = vec4f(rotated * weather.grid.w, 0., 0.);
    let world = center + (transpose(camera.view) * offset).xyz;
    let view = camera.view * vec4f(center, 1.) + offset;
    return Quad(project(view), world, uv, vec4f(at.w * cell.w, 0., -view.z, .05), SNOW);
}

fn sheet(i: u32, uv: vec2f) -> Quad {
    // Each of the three cylinders has 48 segments.
    let layer = i / 48u;
    let radius = weather.sheets[layer];
    let angle = (f32(i % 48u) + uv.x) * (6.2831853 / 48.);
    let world = weather.eye_time.xyz + vec3f(cos(angle) * radius, mix(-10., 16., uv.y), sin(angle) * radius);
    let view = camera.view * vec4f(world, 1.);
    return Quad(project(view), world, vec2f(angle * radius, uv.y), vec4f(1., f32(layer), -view.z, 1.5), SHEET);
}

fn drop(seed: vec4f, corner: vec2f, uv: vec2f, mist: bool) -> Quad {
    let eye = weather.eye_time.xyz;
    let time = weather.eye_time.w;
    let enhanced = weather.settings.x;
    let radius = weather.motion_range.w * mix(1., mix(.22, 1., seed.w * seed.w), enhanced);
    let span = 2. * radius;
    let speed = max(.1, weather.wind_speed.z + (seed.w - .5) * weather.wind_speed.w)
        * mix(1., 1.25 + seed.z * .6, enhanced);
    let wind = weather.wind_speed.xy * (1. + 2. * enhanced);
    let gust = wind + enhanced * vec2f(sin(time * .7) * 4.5, cos(time * .43) * 2.);
    let drift = wind * time + enhanced * vec2f(-cos(time * .7) * 6.43, sin(time * .43) * 4.65);
    let xz = fract(seed.xy + (drift - eye.xz + radius) / span) * span + eye.xz - radius;
    var center = vec3f(xz.x, eye.y + radius - fract(seed.z + time * speed / span) * span, xz.y);
    let opacity = (1. - smoothstep(radius * .7, radius, distance(xz, eye.xz)))
        * smoothstep(.35, 1.2, distance(center, eye));
    if mist {
        let floor_y = roof(xz);
        center.y = floor_y + .4 + seed.z;
        let visible = step(floor_y, eye.y + .5) * step(eye.y - 10., floor_y);
        let view = camera.view * vec4f(center, 1.) + vec4f(corner * vec2f(3., 1.), 0., 0.);
        let world = center + vec3f(0., corner.y, 0.);
        return Quad(project(view), world, uv, vec4f(opacity * visible, seed.w, -view.z, .7), MIST);
    }
    let fall = normalize(vec3f(gust.x, -speed, gust.y) - weather.motion_range.xyz * .2 * enhanced);
    let down = (camera.view * vec4f(fall, 0.)).xyz;
    let side = normalize(vec3f(-down.y, down.x + .00001, 0.));
    let height = weather.streak.y * mix(1., mix(.18, .45 + seed.z * .55, step(.18, seed.w)), enhanced);
    let tip = corner.y * .5 * height;
    let center_view = camera.view * vec4f(center, 1.);
    let min_width = .85 * max(0., -center_view.z) / (camera.projection[1].y * max(1., camera.fade_resolution.w));
    let width = max(weather.streak.x * mix(1., .35 + seed.w * .65, enhanced), enhanced * min_width);
    let view = center_view + vec4f(side * corner.x * width + down * tip, 0.);
    return Quad(project(view), center + fall * tip, uv, vec4f(opacity, seed.w, -view.z, .12 * enhanced), RAIN);
}

fn impact(row: u32, corner: vec2f, uv: vec2f) -> Quad {
    let hit = weather.rows[row];
    let surface = weather.rows[row + 1u];
    let age = (weather.settings.z - hit.w) / .65;
    if age < 0. || age > 1. {
        return Quad(vec4f(2., 2., 2., 1.), hit.xyz, uv, vec4f(0.), IMPACT);
    }
    let normal = normalize(surface.xyz);
    var world = hit.xyz + normal * .025;
    var offset = vec2f(0.);
    if surface.w < .5 {
        let axis = select(vec3f(0., 1., 0.), vec3f(1., 0., 0.), abs(normal.y) > .95);
        let tangent = normalize(cross(normal, axis));
        world += (tangent * corner.x + cross(normal, tangent) * corner.y) * (.035 + age * .30);
    } else {
        world += normal * max(0., age * .65 - age * age * .7);
        offset = corner * vec2f(.08 + age * .2, .13 + age * .08);
    }
    let view = camera.view * vec4f(world, 1.) + vec4f(offset, 0., 0.);
    return Quad(project(view), world, uv, vec4f(age, surface.w, -view.z, .06), IMPACT);
}

@vertex
fn vertex(@builtin(vertex_index) vertex_id: u32, @builtin(instance_index) instance: u32) -> Quad {
    let uv = vec2f(f32(vertex_id & 1u), f32(vertex_id >> 1u));
    let corner = uv * 2. - 1.;
    let start = u32(weather.grid.y * weather.grid.y) / 4u;
    if weather.grid.z > 0. { return flake(instance, start, corner, uv); }
    let count = vec4u(weather.counts);
    if instance < count.x { return sheet(instance, uv); }
    let index = instance - count.x;
    if index < count.y { return drop(weather.rows[start + index], corner, uv, false); }
    let extra = index - count.y;
    if extra < count.z { return drop(weather.rows[start + extra], corner, uv, true); }
    return impact(start + count.y + 2u * (extra - count.z), corner, uv);
}

fn hash(p: vec2f) -> f32 {
    return fract(sin(dot(p, vec2f(127.1, 311.7))) * 43758.5453);
}

fn noise(p: vec2f) -> f32 {
    let i = floor(p);
    let f = smoothstep(vec2f(0.), vec2f(1.), fract(p));
    return mix(mix(hash(i), hash(i + vec2f(1., 0.)), f.x),
               mix(hash(i + vec2f(0., 1.)), hash(i + 1.), f.x), f.y);
}

fn splash(uv: vec2f, age: f32, kind: f32) -> vec4f {
    let r = length(uv * 2. - 1.);
    let life = 1. - age;
    let d = (r - .72) * 20.;
    var a = exp(-d * d) * life * .32;
    if kind > .5 {
        let cells = uv * vec2f(9., 6.);
        let droplet = 1. - smoothstep(.08, .3, length((fract(cells) - .5) * vec2f(1., 1.8)));
        a = droplet * step(.48, hash(floor(cells))) * life * life * .55 * (1. - smoothstep(.5, 1., r));
    }
    return vec4f(.72, .81, .9, a);
}

fn precipitation(v: Quad) -> vec4f {
    if v.kind == IMPACT { return splash(v.uv, v.params.x, v.params.y); }
    let height = roof(v.world.xz);
    if v.kind == SNOW {
        if v.world.y < height { discard; }
        // A raindrop's streak has soft edges and ends.
        let soft = select(1., (1. - abs(v.uv.x * 2. - 1.)) * sin(v.uv.y * 3.14159265), v.params.y > .5);
        return textureSampleLevel(image, tiled, v.uv, 0.) * weather.tint * vec4f(1., 1., 1., v.params.x * soft);
    }
    if v.world.y < height + .04 { discard; }
    let sky = dot(camera.ambient.rgb, vec3f(.3, .59, .11));
    let time = weather.eye_time.w;
    if v.kind == SHEET {
        let layer = u32(v.params.y);
        let scale = vec3f(2.2, 3.4, 5.5)[layer];
        let slant = dot(weather.wind_speed.xy, vec2f(.7)) * .04;
        let uv = vec2f(v.uv.x / scale + v.world.y * slant, (v.world.y + time * weather.settings.y) / (scale * 2.4));
        let a = textureSampleLevel(image, tiled, uv, 0.).a;
        let b = textureSampleLevel(image, tiled, uv * vec2f(1.7, 1.3) + vec2f(.31, time * .21), 0.).a;
        let fade = smoothstep(0., .25, v.uv.y) * (1. - smoothstep(.75, 1., v.uv.y));
        let alpha = mix(a, b, .35) * vec3f(.17, .13, .1)[layer] * weather.sheets.w * fade;
        return vec4f(weather.tint.rgb * clamp(.45 + sky * 1.6, 0., 1.4), alpha);
    }
    let edge = 1. - abs(v.uv.x * 2. - 1.);
    let tip = sin(v.uv.y * 3.14159265);
    var alpha = mix(weather.streak.z, weather.streak.w, v.uv.y) * edge * tip * v.params.x;
    var color = weather.tint.rgb;
    if weather.settings.x > .5 {
        alpha *= mix(1.05, 1.45, v.params.y);
        color *= (.8 + v.params.y * .3) * clamp(.55 + sky * 1.6, 0., 1.4);
        if v.kind == MIST {
            let cloud = noise(v.uv * 5. + vec2f(time * .35, 0.)) * .65 + noise(v.uv * 12. - vec2f(time * .2, 0.)) * .35;
            let q = v.uv * 2. - 1.;
            let boundary = max(0., 1. - dot(q, q));
            alpha = cloud * boundary * boundary * v.params.x * .055;
        }
    }
    return vec4f(color, alpha);
}

@fragment
fn fragment(v: Quad) -> @location(0) vec4f {
    var color = precipitation(v);
    if camera.effects.x > .5 && v.params.w > 0. {
        let ndc = textureLoad(depth, vec2i(v.position.xy), 0) * 2. - 1.;
        let p = camera.projection;
        let z = (ndc * p[3].w - p[3].z) / max(ndc * p[2].w - p[2].z, 1e-7);
        color.a *= clamp((z - v.params.z) / v.params.w, 0., 1.);
    }
    if color.a < .001 { discard; }
    return color;
}
