@group(0) @binding(0) var coverage: texture_depth_2d;

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(corner * 2. - 1., 0., 1.);
}

// Only surviving opaque or cutout fragments have a depth. Treat them as
// the nearest plane in the common, forward [0,1] reconstruction interval.
@fragment
fn fragment(@builtin(position) pos: vec4f) -> @builtin(frag_depth) f32 {
    if textureLoad(coverage, vec2i(pos.xy), 0) >= 1. { discard; }
    return 0.;
}
