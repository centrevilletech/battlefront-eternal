// The source view exposes a single mip level. For even dimensions each linear
// sample averages the corresponding two by two block of the previous mip.
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear: sampler;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn triangle(@builtin(vertex_index) id: u32) -> Vertex {
    let uv = vec2f(f32((id << 1u) & 2u), f32(id & 2u));
    return Vertex(vec4f(uv * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.), uv);
}

@fragment
fn downsample(v: Vertex) -> @location(0) vec4f {
    return textureSampleLevel(source, linear, v.uv, 0.);
}
