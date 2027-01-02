// The shared rolling trail publishes world-space births. Integrate once at
// the batch's own time and turn each quad into that eye's view plane.
struct Dust {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) tint: vec3f,
    @location(2) @interpolate(flat) seed_age_alpha: vec3f,
    @location(3) depth: f32,
}

@vertex
fn drift(@location(0) birth: vec4f, @location(1) velocity: vec4f,
         @location(2) shape: vec4f, @location(3) clock_tint: vec4f,
         @builtin(vertex_index) id: u32) -> Dust {
    let t = max(clock_tint.x - birth.w, 0.);
    let age = clamp(t / velocity.w, 0., 1.);
    var at = birth.xyz + velocity.xyz * ((1. - exp(-t * 1.8)) / 1.8);
    let seed = shape.y;
    at += t * vec3f(.13 * sin(seed + t * 1.6), .18, .13 * cos(seed * 1.7 + t));
    let center = camera.view * vec4f(at, 1.);
    let uv = plane_uv(id);
    let p = uv * 2. - 1.;
    let angle = seed + .35 * age;
    let rotated = p * cos(angle) + vec2f(p.y, -p.x) * sin(angle);
    let extent = shape.x * (.45 + age * 2.8);
    let view = center + vec4f(rotated * extent * vec2f(1.6, .85), 0., 0.);
    return Dust(project(view), uv, clock_tint.yzw, vec3f(seed, age, shape.z), -center.z);
}

@fragment
fn dust(v: Dust) -> @location(0) vec4f {
    let age = v.seed_age_alpha.y;
    let q = v.uv * 2. - 1.;
    let edge = pow(max(1. - dot(q, q), 0.), 1.8);
    let flow = v.uv * vec2f(4.5, 7.) + vec2f(v.seed_age_alpha.x, -age * 1.6);
    let wisps = noise(flow) * .65 + noise(flow * 2.1 + 3.7) * .35;
    var alpha = edge * smoothstep(0., .09, age) * pow(1. - age, 1.5);
    alpha *= smoothstep(.2, .72, wisps) * v.seed_age_alpha.z;
    if camera.effects.x > .5 {
        alpha *= smoothstep(0., .35, surface(v.position.xy) - v.depth);
    }
    alpha *= smoothstep(.3, 1.2, v.depth);
    if alpha < .002 { discard; }
    let range = camera.fog_range_lights.xy;
    let fog = clamp((v.depth - range.x) / max(range.y - range.x, 1.), 0., 1.);
    return vec4f(mix(v.tint * (.8 + wisps * .3), camera.fog.rgb, fog), alpha);
}
