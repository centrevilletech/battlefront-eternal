// Authored effects/shock-s0. Posed normals are already in world space.
// The signal is evaluated at the same bind coordinates for both eyes.
struct Skin {
    @builtin(position) position: vec4f,
    @location(0) rest: vec3f,
    @location(1) normal: vec3f,
    @location(2) view: vec3f,
    @location(3) @interpolate(flat) control: vec3f,
    @location(4) @interpolate(flat) color: vec3f,
}

@vertex
fn skin(@location(0) position: vec3f, @location(1) normal: vec3f,
        @location(2) rest: vec3f, @location(3) effect: vec4f, @location(4) color: vec4f) -> Skin {
    let view = camera.view * vec4f(position + normal * effect.w, 1.);
    let clip = camera.projection * view;
    let raster = vec4f(clip.xy + camera.sample_offset.xy * clip.w, (clip.z + clip.w) * .5, clip.w);
    let n = (camera.view * vec4f(normal, 0.)).xyz;
    return Skin(raster, rest, n, view.xyz, effect.xyz, color.xyz);
}

fn cell(p: vec3f) -> f32 {
    return fract(sin(dot(p, vec3f(127.1, 311.7, 74.7))) * 43758.5453);
}

fn plane(p: vec3f, f: vec2f) -> f32 {
    let x = vec3f(1., 0., 0.);
    let y = vec3f(0., 1., 0.);
    return mix(mix(cell(p), cell(p + x), f.x), mix(cell(p + y), cell(p + x + y), f.x), f.y);
}

fn field(p: vec3f) -> f32 {
    let i = floor(p);
    let t = fract(p);
    let f = t * t * (3. - 2. * t);
    return mix(plane(i, f.xy), plane(i + vec3f(0., 0., 1.), f.xy), f.z);
}

@fragment
fn shock(v: Skin) -> @location(0) vec4f {
    let facing = abs(dot(normalize(v.normal), normalize(-v.view)));
    let rim = pow(max(0., 1. - facing), 2.2);
    let tick = floor(v.control.x * 24.);
    let q = v.rest * 6.5 + vec3f(v.control.z, tick * 1.37, tick * .71);
    let n = field(q) * .62 + field(q * 2.15 + 3.1) * .38;
    let m = field(q * 1.3 + vec3f(5.2, -tick * .9, 1.7));
    let vein = 1. - smoothstep(0., .045, abs(n - .5));
    let second = 1. - smoothstep(0., .03, abs(m - .5));
    let web = max(vein, second * .7);
    let c = v.color * (rim * .85 + web * (.9 + rim)) + vec3f(.85, .92, 1.) * web * web * .9;
    // Keep the translucent body's range fade independent of the close-up
    // fade and of the lightning owner's lifetime envelope.
    let range = camera.effects.zw;
    var fade = 1.;
    if range.y > 0. && range.y > range.x {
        fade = clamp((range.y + v.view.z) / max(1., range.y - range.x), 0., 1.);
    }
    return vec4f(c * v.control.y * fade * fade, 1.);
}
