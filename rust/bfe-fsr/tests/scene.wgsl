// Move a patterned surface across a flat background. The projection
// displaces the samples, but the motion vectors exclude that jitter.
@group(0) @binding(0) var<uniform> params: vec4f;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32(i & 1u) * 4. - 1., f32(i & 2u) * 2. - 1., 0., 1.);
}

struct Fragment {
    @location(0) color: vec4f,
    @location(1) motion: vec2f,
    @builtin(frag_depth) depth: f32,
}

@fragment
fn fs(@builtin(position) pixel: vec4f) -> Fragment {
    let q = pixel.xy - params.xy - vec2f(params.z, 0.);
    let wall = vec4f(31., 120., 216., 255.) / 255.;
    if q.x < 8. || q.x > 92. || q.y < 8. || q.y > 56. {
        return Fragment(wall, vec2f(0.), 0.92);
    }
    let bands = fract((q.x + q.y * 0.625) / 3.6) < 0.45;
    let rgb = select(vec3f(0.16, 0.22, 0.12), vec3f(0.88, 0.81, 0.07), bands);
    return Fragment(vec4f(rgb, 1.), vec2f(params.w, 0.), 0.35);
}

// A downstream pass must be able to sample the output in the same encoder.
@group(0) @binding(1) var upscaled: texture_2d<f32>;
@group(0) @binding(2) var display: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn post(@builtin(global_invocation_id) id: vec3u) {
    if all(id.xy < textureDimensions(upscaled)) {
        textureStore(display, id.xy, textureLoad(upscaled, id.xy, 0));
    }
}
