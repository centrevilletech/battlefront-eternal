// The HUD batch uses a WebGL perspective camera and GL texture row order.
struct Camera {
    projection: mat4x4f,
    model_view: mat4x4f,
}
@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var map: texture_2d<f32>;
@group(1) @binding(1) var map_sampler: sampler;
@group(2) @binding(0) var mask: texture_2d<f32>;
@group(2) @binding(1) var mask_sampler: sampler;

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
    let p = camera.projection * camera.model_view * vec4f(position, 1.);
    // Match readPixels: row zero holds the bottom of the canvas. The
    // compositor already flips this layer. Map GL clip depth to [0, w].
    return Vertex(vec4f(p.x, -p.y, (p.z + p.w) * 0.5, p.w), uv, mask_uv, tint, flags);
}

@fragment
fn fragment(v: Vertex) -> @location(0) vec4f {
    var color = textureSample(map, map_sampler, v.uv);
    // The glyph texture holds coverage alone.
    color = select(color, vec4f(1., 1., 1., color.r), (v.flags & 2u) != 0u) * v.tint;
    let dx = dpdx(v.mask_uv);
    let dy = dpdy(v.mask_uv);
    if (v.flags & 1u) != 0u {
        color.a *= textureSampleGrad(mask, mask_sampler, v.mask_uv, dx, dy).a;
    }
    // The blend unit premultiplies by the final alpha exactly once.
    return color;
}
