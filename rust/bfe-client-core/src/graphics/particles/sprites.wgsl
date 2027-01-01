// The battle renderer shares the game camera and the material texture bank.
@group(2) @binding(1) var image_sampler: sampler;
@group(2) @binding(2) var image: texture_2d<f32>;
@group(3) @binding(0) var<storage, read> tracks: array<vec4f>;
@group(3) @binding(1) var<storage, read> emitters: array<vec4f>;

@group(1) @binding(0) var opaque_depth: texture_depth_2d;

// Reconstruct depth in this eye's own projection. Depth textures use
// WebGPU's [0,1] range while the game camera supplies GL projection matrices.
fn intersection_alpha(position: vec2f, distance: f32, radius: f32) -> f32 {
    if camera.effects.x == 0. || radius <= 0. { return 1.; }
    let ndc = textureLoad(opaque_depth, vec2i(position), 0) * 2. - 1.;
    let z = camera.projection[2];
    let w = camera.projection[3];
    let denom = ndc * z.w - z.z;
    if abs(denom) < .000001 { return 1.; }
    let surface = (ndc * w.w - w.z) / denom;
    return smoothstep(0., radius, surface - distance);
}

struct Sprite {
    @location(0) position: vec3f,
    @location(1) flags: u32,
    @location(2) color: vec4f,
    @location(3) shape: vec4f,
    @location(4) axis: vec3f,
    @location(5) axis2: vec3f,
    @location(6) frame: vec4f,
}
struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) depth: f32,
    @location(3) radius: f32,
}

fn rotate(p: vec3f, q: vec4f) -> vec3f {
    return p + 2. * cross(q.xyz, cross(q.xyz, p) + q.w * p);
}

fn fraction(time: f32, span: f32) -> f32 {
    if span <= 0. { return 1.; }
    return min(time / span, 1.);
}

// The prepared animation texture contains 64 RGBA columns per definition.
// Values at 4, 20 and 36 begin the velocity, size and color key pairs.
fn animate(spawn: Sprite) -> Sprite {
    var p = spawn;
    let e = 3u * u32(spawn.frame.z);
    let origin = emitters[e];
    let turn = emitters[e + 1u];
    let clock = emitters[e + 2u];
    let age = max(0., clock.x - spawn.frame.x);
    let t = 64u * u32(spawn.frame.w);
    let counts = vec3u(tracks[t].xyz);
    let settings = tracks[t + 1u];
    let atlas = tracks[t + 2u];
    var velocity = spawn.axis;
    var delta = vec3f(0.);
    var left = age;
    for (var i = 0u; i < min(8u, counts.x) && left > 0.; i++) {
        let key = tracks[t + 4u + 2u * i];
        let value = tracks[t + 5u + 2u * i].xyz;
        var change = vec3f(0.);
        if key.y == 1. { change = value; }
        if key.y == 2. { change = value - velocity; }
        if key.y == 3. { change = velocity * (value.x - 1.); }
        let dt = clamp(key.x, 0., left);
        let f = fraction(left, key.x);
        delta += (velocity + change * (.5 * f)) * dt;
        velocity += change * f;
        left -= dt;
    }
    p.position += delta + velocity * left;
    if settings.w > .5 {
        p.position = rotate(p.position, turn);
        velocity = rotate(velocity, turn);
    }
    p.position += origin.xyz * settings.y;
    var size = spawn.shape.x;
    left = age;
    for (var i = 0u; i < min(8u, counts.y) && left >= 0.; i++) {
        let key = tracks[t + 20u + 2u * i];
        let value = tracks[t + 21u + 2u * i].x;
        let f = fraction(left, key.x);
        if key.y == 1. { size *= 1. + (value - 1.) * f; }
        if key.y == 2. { size += value * f; }
        if key.y == 3. { size += (value - size) * f; }
        left -= key.x;
        if f < 1. { break; }
    }
    left = age;
    for (var i = 0u; i < min(8u, counts.z); i++) {
        let key = tracks[t + 36u + 2u * i];
        let value = tracks[t + 37u + 2u * i];
        let f = fraction(left, key.x);
        if key.y == 1. { p.color += (value - p.color) * f; }
        if key.y == 2. { p.color = clamp(p.color + value * f, vec4f(0.), vec4f(1.)); }
        left -= key.x;
        if f < 1. { break; }
    }
    p.color *= origin.w;
    let angle = spawn.shape.y + spawn.shape.z * age;
    let speed = length(velocity);
    p.shape = vec4f(size * clock.y, angle, speed * settings.z, settings.x);
    p.axis = vec3f(0., 0., 1.);
    p.axis2 = vec3f(1., 0., 0.);
    if settings.x > 1.5 {
        p.axis = rotate(vec3f(cos(angle), 0., sin(angle)), turn);
        p.axis2 = rotate(vec3f(-sin(angle), 0., cos(angle)), turn);
    } else if settings.x > .5 && speed > 0. {
        p.axis = velocity / speed;
    }
    p.frame = vec4f(0., 0., 1., 1.);
    if atlas.x > 0. && atlas.y > 0. {
        let frame = floor(age / atlas.x);
        let cell = select(min(frame, atlas.z - 1.), frame % atlas.z, atlas.w < 0.);
        let rows = select(abs(atlas.w), atlas.y, atlas.w == 0.);
        p.frame = vec4f(cell % atlas.y, floor(cell / atlas.y), 1., 1.) / vec2f(atlas.y, rows).xyxy;
    }
    if settings.x == 1. && speed < .0001 { p.shape.x = 0.; }
    return p;
}

fn corner_at(id: u32) -> vec2f {
    return array<vec2f,6>(vec2f(-1.,-1.),vec2f(1.,-1.),vec2f(1.,1.),
        vec2f(-1.,-1.),vec2f(1.,1.),vec2f(-1.,1.))[id];
}

@vertex
fn vertex(sprite: Sprite, @builtin(vertex_index) id: u32) -> Vertex {
    let corner = corner_at(id);
    var p = sprite;
    let dome = p.shape.w >= 4.;
    if dome { p.shape.w -= 4.; }
    if (p.flags & 1u) != 0u { p = animate(sprite); }
    let size = p.shape.x;
    if size <= 0. { return Vertex(vec4f(2., 2., 2., 1.), vec2f(0.), vec4f(0.), 0., 0.); }
    var uv = .5 * corner + .5;
    var mv: vec4f;
    if p.shape.w > 1.5 {
        let flat = p.position + (p.axis * corner.x + p.axis2 * corner.y) * size;
        mv = camera.view * vec4f(flat, 1.);
    } else if p.shape.w > .5 {
        let head = uv.y;
        let dir = normalize(p.axis + vec3f(0., 1e-6, 0.));
        mv = camera.view * vec4f(p.position - dir * ((1. - head) * p.shape.z), 1.);
        let along = normalize((camera.view * vec4f(dir, 0.)).xyz);
        let side = normalize(cross(along, normalize(mv.xyz)) + vec3f(1e-6, 0., 0.));
        mv += vec4f(side * corner.x * size * mix(p.axis2.x, 1., head), 0.);
        uv = vec2f(1. - head, uv.x);
    } else {
        mv = camera.view * vec4f(p.position, 1.);
        if (p.flags & 2u) != 0u {
            p.color.a *= clamp((-mv.z - 1.) / (2. * size), 0., 1.);
        }
        let c = cos(p.shape.y);
        let s = sin(p.shape.y);
        mv += vec4f(vec2f(c*corner.x - s*corner.y, s*corner.x + c*corner.y) * size, 0., 0.);
    }
    if (p.flags & 4u) != 0u { p.color *= vec4f(1.4, 1.4, 1.4, 1.); }
    var clip = camera.projection * mv;
    clip += vec4f(camera.sample_offset.xy * clip.w, 0., 0.);
    clip.z = .5 * (clip.z + clip.w);
    if dome {
        clip.z = clip.w;
        return Vertex(clip, p.frame.xy + uv * p.frame.zw, p.color, 0., 0.);
    }
    // Keep flat decals directly on their receiving surface.
    let radius = select(clamp(size * .6, .04, .6), 0., p.shape.w > 1.5);
    return Vertex(clip, p.frame.xy + uv * p.frame.zw, p.color, -mv.z, radius);
}

@fragment
fn fragment(v: Vertex) -> @location(0) vec4f {
    var color = textureSample(image, image_sampler, v.uv) * v.color;
    let range = camera.fade_resolution.xy;
    let fade = clamp((range.y - v.depth) / max(range.y - range.x, 1.), 0., 1.);
    color.a *= fade * fade * intersection_alpha(v.position.xy, v.depth, v.radius);
    if color.a < .002 { discard; }
    return color;
}
