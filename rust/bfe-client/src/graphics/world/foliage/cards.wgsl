// Shared by the scene and the sun. The depth pass must see the same
// head-facing, wind-displaced and partially sunk geometry as both eyes.
struct Basis {
    eye_time: vec4f,
    right_end: vec4f,
    up_stereo: vec4f,
    back: vec4f,
}
@group(2) @binding(0) var<uniform> head: Basis;
@group(2) @binding(1) var<uniform> plant: vec4f; // grass flag, wiggle amount
@group(2) @binding(2) var<storage, read> rows: array<vec4f>;

struct Card {
    @location(0) position: vec3f,
    @location(1) color: vec4f,
    @location(2) uv: vec2f,
    @location(3) corner: vec2f,
    @location(4) shape: vec4f, // width, height, turn coefficient, phase
    @location(5) rate: f32,
    @location(6) id: u32,
}
struct Placement {
    origin: vec3f,
    tint: vec3f,
    axes: mat3x3f,
    reach: f32,
}

// Read the original sixteen floats without widening each vec3 to a vec4.
fn placement(id: u32) -> Placement {
    let start = id * 4u;
    let a = rows[start];
    let b = rows[start + 1u];
    let c = rows[start + 2u];
    let d = rows[start + 3u];
    return Placement(a.xyz, vec3f(a.w, b.xy),
        mat3x3f(vec3f(b.zw, c.x), c.yzw, d.xyz), d.w);
}

// UNORM texture alpha cannot rescue an entire card below this threshold.
// Cull it in both passes, including the exact zero-coverage boundary.
const card_cutoff: f32 = .25;
const outside_clip = vec4f(2., 2., 2., 1.);

struct Posed {
    world: vec3f,
    fade: f32,
}

fn pose(v: Card, p: Placement, basis: Basis) -> Posed {
    let eye = basis.eye_time.xyz;
    let right = basis.right_end.xyz;
    let back = basis.back.xyz;
    let turn = v.shape.z;
    let sway = sin(v.shape.w + v.rate * basis.eye_time.w);
    let reach = select(basis.right_end.w, p.reach, p.reach > 0.);
    if plant.x > .5 {
        let depth = -dot(p.origin - eye, back);
        let fade = clamp((reach - depth) / 20., 0., 1.);
        let sink = 1. - (1. - fade) * (1. - fade);
        let width = (right * (1.1 * (1. - abs(turn))) + back * (1.1 * turn)) * v.shape.x;
        let lean = normalize(vec3f(0., 1., 0.) - back * (.7 * back.y));
        let rise = lean * v.shape.y * sink + width * (.08 * sway);
        var local = vec3f(v.position.x, v.position.y * sink, v.position.z) + width * v.corner.x;
        if v.corner.y > 0. {
            local += rise;
        } else if v.position.y < 0. {
            local += rise * min(1., -v.position.y / max(v.shape.x, 1e-6));
        }
        return Posed(p.origin + p.axes * local, 1.);
    }

    // The patch test allows overhang. Each leaf still fades and clips by
    // the depth of its own centre, including the camera-facing offset.
    let center = v.position + back * .1;
    let depth = -dot(p.origin + p.axes * center - eye, back);
    let fade = clamp((reach - depth) / max(.4 * reach, 1e-6), 0., 1.);
    let width = normalize(right + back * (.3 * turn)) * v.shape.x;
    var local = center + basis.up_stereo.xyz * (v.shape.y * v.corner.y) + width * v.corner.x;
    if v.corner.y > 0. { local += width * (plant.y * sway); }
    return Posed(p.origin + p.axes * local, select(fade, -1., depth > reach));
}
