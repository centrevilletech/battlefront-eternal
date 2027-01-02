// The scene is still above display white. These samples never include the HUD.
struct Interpolated {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}
@vertex
fn vertex(@builtin(vertex_index) id: u32) -> Interpolated {
    let uv = vec2f(f32((id << 1u) & 2u), f32(id & 2u));
    return Interpolated(vec4f(uv * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.), uv);
}

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var scene: texture_2d<f32>;
@group(0) @binding(2) var linear: sampler;
fn tap(uv: vec2f) -> vec3f {
    return textureSampleLevel(source, linear, uv, 0.).rgb;
}
@group(0) @binding(4) var blurred: texture_2d<f32>;
@group(0) @binding(5) var<uniform> effects: vec4f;

// The map and vehicle effects precede either bloom composite.
fn focused(v: Interpolated) -> vec3f {
    let sharp = textureLoad(scene, vec2i(v.position.xy), 0).rgb;
    var color = sharp;
    if effects.x > 0. {
        color = mix(color, textureSampleLevel(blurred, linear, v.uv, 0.).rgb, effects.x);
    }
    if effects.y > .0001 {
        let radial = v.uv - vec2f(.5);
        let iris = smoothstep(.16, .62, length(radial));
        let streak = (radial + vec2f(effects.z * .12, 0.)) * effects.y * iris;
        var trail = sharp;
        for (var i = 1; i < 6; i++) {
            let uv = clamp(v.uv - streak * (f32(i) * .2), vec2f(.001), vec2f(.999));
            trail += textureSampleLevel(scene, linear, uv, 0.).rgb;
        }
        color = mix(color, trail / 6., iris * .85);
    }
    return color;
}
