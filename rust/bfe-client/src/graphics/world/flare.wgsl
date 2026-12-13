// effects/sun-s2. The map gives radii in 120ths of the distance to the sun.
struct SunFlare {
    aim: vec4f, // Direction to the disc and the live Enhanced flag.
    disc: vec4f, // RGB and radius.
    rings: array<vec4f, 3>,
    radii: vec4f,
    glare: vec4f, // Outer size, copy count, initial alpha, spike size.
    spike: vec4f,
}
@group(1) @binding(0) var<uniform> flare: SunFlare;

struct Projected {
    @builtin(position) position: vec4f,
    @location(0) at: vec2f,
    @location(1) @interpolate(flat) reach: f32,
    @location(2) @interpolate(flat) middle: f32, // Negative when glare is offscreen.
    @location(3) @interpolate(flat) tip0: vec4f,
    @location(4) @interpolate(flat) tip1: vec4f,
    @location(5) @interpolate(flat) tip2: vec4f,
}

const TAU = 6.2831853;

// Each pair of tips belongs to two counter-rotating triangles.
fn tips(turn: f32, size: f32, i: f32) -> vec4f {
    let a = turn + i * TAU / 3.;
    let b = TAU / 6. - turn + i * TAU / 3.;
    return size * vec4f(cos(a), 2. * sin(a), 2.5 * cos(b), sin(b));
}

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> Projected {
    let view = mat3x3f(camera.view[0].xyz, camera.view[1].xyz, camera.view[2].xyz);
    let aim = flare.aim.xyz;
    let seen = view * aim;
    let scale = vec2f(camera.projection[0].x, camera.projection[1].y);
    let tangent = seen.xy / max(-seen.z, 1e-4);
    // GL uses the unshifted lens tangents for the glare's visibility,
    // rotation and intensity. The asymmetric eye shift enters projection below.
    let place = scale * tangent;
    var v: Projected;
    v.reach = max(flare.radii.z, flare.disc.w * 1.1);
    v.middle = -1.;
    if seen.z < 0. && all(abs(place) < vec2f(1.)) {
        v.middle = max(1. - .5 * dot(place, place), 0.);
        let spike_size = flare.glare.w * max(flare.disc.r, max(flare.disc.g, flare.disc.b));
        let longest = .283 * 2. * spike_size * 2.5;
        v.reach = max(v.reach, max(flare.glare.x * 1.42, longest));
        if spike_size > 0. && flare.spike.a > 0. {
            let size = .283 * (1. + v.middle) * spike_size;
            let turn = (tangent.y * 2. + tangent.x) * .5 * TAU;
            v.tip0 = tips(turn, size, 0.);
            v.tip1 = tips(turn, size, 1.);
            v.tip2 = tips(turn, size, 2.);
        }
    }

    // Project a bounded quad on the tangent plane. Perspective interpolation
    // of 'at' recovers GL's ray / dot(ray, aim) intersection, including when
    // the centre is offscreen. Camera translation cannot move a distant sun.
    let world = transpose(view);
    var right = world[0] - aim * dot(world[0], aim);
    if dot(right, right) < 1e-10 {
        right = world[1] - aim * dot(world[1], aim);
    }
    right = normalize(right);
    let up = cross(right, aim);
    let corner = vec2f(f32(i & 1u), f32(i >> 1u)) * 2. - 1.;
    v.at = corner * v.reach;
    let ray = view * (aim + (right * v.at.x + up * v.at.y) / 120.);
    let w = -ray.z;
    let xy = scale * ray.xy - camera.projection[2].xy * w;
    v.position = vec4f(xy + camera.sample_offset.xy * w, w, w);
    return v;
}

fn picture(radius: f32) -> vec3f {
    let enhanced = flare.aim.w > .5;
    let r = flare.radii;
    var halo = vec4f(0.);
    if radius >= r.x && radius < r.z {
        let inner = radius < r.y;
        let span = select(r.yz, r.xy, inner);
        var t = (radius - span.x) / max(span.y - span.x, .0001);
        if enhanced { t = t * t * (3. - 2. * t); }
        let a = select(flare.rings[1], flare.rings[0], inner);
        let b = select(flare.rings[2], flare.rings[1], inner);
        halo = mix(a, b, t);
    }
    let size = flare.disc.w;
    var limb = step(radius, size);
    if enhanced {
        limb = 0.;
        if size > 0. { limb = 1. - smoothstep(size * .86, size * 1.06, radius); }
    }
    return halo.rgb * halo.a + flare.disc.rgb * limb;
}

// Barycentric weight of the centre of a triangle fan with transparent tips.
fn wedge(at: vec2f, a: vec2f, b: vec2f) -> f32 {
    let det = a.x * b.y - a.y * b.x;
    if abs(det) < 1e-6 { return 0.; }
    let la = (at.x * b.y - at.y * b.x) / det;
    let lb = (a.x * at.y - a.y * at.x) / det;
    if la < 0. || lb < 0. || la + lb > 1. { return 0.; }
    return 1. - la - lb;
}

fn star(at: vec2f, a: vec2f, b: vec2f, c: vec2f) -> f32 {
    return max(wedge(at, a, b), max(wedge(at, b, c), wedge(at, c, a)));
}

@fragment
fn fragment(v: Projected) -> @location(0) vec4f {
    let radius = length(v.at);
    if radius >= v.reach { discard; }
    var color = picture(radius);
    if v.middle >= 0. {
        let enhanced = flare.aim.w > .5;
        let strength = select(1., .6, enhanced);
        let disc = flare.disc.w;
        let copies = flare.glare.y;
        // Classic clips each repeated picture to a square. Enhanced
        // uses its actual radius and tones down both glare and spikes.
        let extent = select(max(abs(v.at.x), abs(v.at.y)), radius, enhanced);
        if disc > 0. && flare.glare.x > max(disc, extent) && copies > 0. {
            var glare = vec3f(0.);
            for (var k = 0u; k < 64u; k++) {
                if f32(k) >= copies { break; }
                let share = 1. - f32(k) / copies;
                let alpha = flare.glare.z * share * share * share;
                if alpha * 255. < 3. { break; }
                let size = disc + f32(k + 1u) * (flare.glare.x - disc) / copies;
                if extent < size {
                    glare += alpha * picture(radius * disc / size);
                }
            }
            color += glare * strength;
        }
        if flare.glare.w > 0. && flare.spike.a > 0. {
            let light = star(v.at, v.tip0.xy, v.tip1.xy, v.tip2.xy)
                      + star(v.at, v.tip0.zw, v.tip1.zw, v.tip2.zw);
            color += flare.spike.rgb * flare.spike.a * v.middle * light * strength;
        }
    }
    return vec4f(color, 1.);
}
