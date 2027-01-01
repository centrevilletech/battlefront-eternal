// Page and both loading screens use the same fixed-depth anchor plane.
// The interface's upper left is (-512,+384). wgpu's row zero is the top.
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var linear: sampler;
@group(1) @binding(0) var mask: texture_2d<f32>;
@group(1) @binding(1) var mask_sampler: sampler;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) mask_uv: vec2f,
    @location(2) tint: vec4f,
    @location(3) @interpolate(flat) flags: u32,
}

@vertex
fn vertex(
    @location(0) position: vec3f,
    @location(1) uv: vec2f,
    @location(2) mask_uv: vec2f,
    @location(3) tint: vec4f,
    @builtin(instance_index) flags: u32,
) -> Vertex {
    return Vertex(vec4f(position.xy / vec2f(512., 384.), 0., 1.), uv, mask_uv, tint, flags);
}

@fragment
fn shell(v: Vertex) -> @location(0) vec4f {
    var color = textureSample(picture, linear, v.uv);
    // The glyph texture holds coverage alone.
    color = select(color, vec4f(1., 1., 1., color.r), (v.flags & 2u) != 0u) * v.tint;
    if (v.flags & 1u) != 0u {
        color.a *= textureSampleLevel(mask, mask_sampler, v.mask_uv, 0.).a;
    }
    // Maps and gradients are straight-alpha. The blend unit premultiplies once.
    return color;
}
