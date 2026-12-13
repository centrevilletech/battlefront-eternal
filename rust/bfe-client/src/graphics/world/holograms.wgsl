// Basic post effects use the authored texture modulated by the live team
// color and capture fade. The depth-tested faces are added to the scene.
@group(1) @binding(0) var surface: texture_2d<f32>;
@group(1) @binding(1) var filtering: sampler;

struct Varying {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) tint: vec4f,
}

@vertex
fn vertex(@location(0) position: vec3f, @location(1) uv: vec2f,
          @location(2) x: vec4f, @location(3) y: vec4f, @location(4) z: vec4f,
          @location(5) center: vec4f, @location(6) tint: vec4f,
          @location(7) animation: vec2f) -> Varying {
    var view: vec4f;
    if animation.y > .5 {
        // Halo and flare are oriented to this eye. Keep the scale and
        // center from the published billboard matrix.
        let offset = position.xy * vec2f(length(x.xyz), length(y.xyz));
        view = camera.view * center + vec4f(offset, 0., 0.);
    } else {
        view = camera.view * mat4x4f(x, y, z, center) * vec4f(position, 1.);
    }
    let p = camera.projection * view;
    let clip = vec4f(p.xy + p.w * camera.sample_offset.xy, (p.z + p.w) * .5, p.w);
    return Varying(clip, uv + vec2f(0., animation.x), tint);
}

@fragment
fn fragment(v: Varying) -> @location(0) vec4f {
    return textureSample(surface, filtering, v.uv) * v.tint;
}
