@group(0) @binding(1) var opaque: texture_2d<f32>;
@group(0) @binding(2) var scene: texture_2d<f32>;
@group(0) @binding(3) var depth: texture_depth_2d;

@vertex
fn vertex(@builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((id << 1u) & 2u), f32(id & 2u));
    return vec4f(uv * 2. - 1., 0., 1.);
}

fn contribution(p: vec2i) -> f32 {
    // The foreground pass has already marked surviving first-person
    // surfaces at the near plane. They have their own motion history.
    if textureLoad(depth, p, 0) == 0. { return 0.; }
    let delta = abs(textureLoad(scene, p, 0).rgb - textureLoad(opaque, p, 0).rgb);
    // Saturated glows can have little luma. Ignore alpha, quantization
    // noise and weak haze. Keep a little history even for bright sparks.
    let change = max(max(delta.r, delta.g), delta.b);
    return .9 * smoothstep(.015, .65, change);
}

@fragment
fn raster(@builtin(position) p: vec4f) -> @location(0) f32 {
    return contribution(vec2i(p.xy));
}

// XeSS requests an unjittered input-resolution responsive mask. Resample
// coverage after the absolute difference, so opposite colors cannot cancel.
@fragment
fn stable(@builtin(position) p: vec4f) -> @location(0) f32 {
    let size = textureDimensions(scene);
    let offset = camera.sample_offset.xy * vec2f(size) * vec2f(.5, -.5);
    let q = p.xy - .5 + offset;
    let a = vec2i(floor(q));
    let b = clamp(a + 1, vec2i(0), vec2i(size) - 1);
    let lo = max(a, vec2i(0));
    let w = fract(q);
    return mix(mix(contribution(lo), contribution(vec2i(b.x, lo.y)), w.x),
               mix(contribution(vec2i(lo.x, b.y)), contribution(b), w.x), w.y);
}
