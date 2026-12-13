// A moving, nearer red diamond in front of a blue wall. Static slanted
// stripes stress subpixel accumulation independently of object motion.
struct Params {
    size: vec2f,
    jitter: vec2f,
    center: vec2f,
    velocity: vec2f,
}
@group(0) @binding(0) var<uniform> p: Params;

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(uv * 2. - 1., 0., 1.);
}

struct Fragment {
    @location(0) color: vec4f,
    @location(1) motion: vec2f,
    @builtin(frag_depth) depth: f32,
}

@fragment
fn fragment(@builtin(position) pixel: vec4f) -> Fragment {
    let uv = (pixel.xy - p.jitter) / p.size;
    let d = abs(uv - p.center);
    let foreground = d.x + d.y * 0.8 < 0.125;
    let stripe = uv.y < 0.18 && fract((uv.x + uv.y * 0.27) * 129.0) < 0.45;
    let wall = select(vec3f(0.09, 0.25, 0.85), vec3f(0.83, 0.79, 0.12), stripe);
    let rgb = select(wall, vec3f(0.87, 0.16, 0.06), foreground);
    return Fragment(vec4f(rgb, 1.), select(vec2f(0.), p.velocity, foreground),
                    select(0.89, 0.27, foreground));
}
