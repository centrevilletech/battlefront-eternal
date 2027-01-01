@group(0) @binding(0) var colors: texture_2d<f32>;
@group(0) @binding(1) var motion: texture_2d<f32>;
@group(0) @binding(2) var linear: sampler;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let uv = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4f(uv * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.), uv);
}

struct Output {
    @location(0) color: vec4f,
    @location(1) motion: vec2f,
}

@fragment
fn backdrop(v: Vertex) -> @location(0) vec4f {
    return textureLoad(colors, vec2i(v.position.xy), 0);
}

@fragment
fn fragment(v: Vertex) -> Output {
    return Output(textureSampleLevel(colors, linear, v.uv, 0.),
                  textureSampleLevel(motion, linear, v.uv, 0.).xy);
}
