@group(0) @binding(0) var<uniform> water: WaterDraw;
@group(0) @binding(1) var screen_sampler: sampler;
@group(0) @binding(2) var scene_depth: texture_depth_2d;
@group(0) @binding(3) var scene_color: texture_2d<f32>;
@group(1) @binding(0) var resolved: texture_2d<f32>;

@vertex
fn screen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let xy = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4f(xy * 2. - 1., 0., 1.);
}

// High and Ultra. The copy includes all translucent draws, before the
// independent foreground depth pass. Convert the original GL drift to
// top-left image coordinates for both the phase and the displacement.
@fragment
fn fog(@builtin(position) p: vec4f) -> @location(0) vec4f {
    let size = vec2i(textureDimensions(scene_depth));
    let uv = p.xy / vec2f(size);
    let t = water.clocks.x;
    let drift = vec2f(sin((1. - uv.y) * 25. + t * .7), -cos(uv.x * 21. + t * .55)) * .0007;
    let at = clamp(uv + drift, vec2f(.001), vec2f(.999));
    let pixel = clamp(vec2i(at * vec2f(size)), vec2i(0), size - 1);
    let z = textureLoad(scene_depth, pixel, 0);
    let d = water_view_depth(z, water.span.xy);
    let source = textureSampleLevel(scene_color, screen_sampler, at, 0.).rgb;
    let transmission = exp(-d * vec3f(.105, .045, .065));
    let scattering = water.scattering_far.rgb * vec3f(.3, .55, .52);
    return vec4f(mix(scattering, source * vec3f(.86, .98, .93), transmission), 1.);
}

// Low. XR can blend in place. The desktop version reads the completed
// reconstruction and writes an independent image, preserving its history.
@fragment
fn tint() -> @location(0) vec4f {
    return water.underwater;
}

@fragment
fn tint_resolved(@builtin(position) p: vec4f) -> @location(0) vec4f {
    let source = textureLoad(resolved, vec2i(p.xy), 0);
    let overlay = water.underwater;
    return vec4f(mix(source.rgb, overlay.rgb, overlay.a), overlay.a + source.a * (1. - overlay.a));
}
