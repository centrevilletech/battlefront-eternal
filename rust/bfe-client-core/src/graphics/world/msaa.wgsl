// Resolve only the covered samples. Sky and distant detail are already in
// the destination. Use source coverage for both color and motion blending.
@group(0) @binding(0) var colors: texture_multisampled_2d<f32>;
@group(0) @binding(1) var motion: texture_multisampled_2d<f32>;
@group(0) @binding(2) var depths: texture_depth_multisampled_2d;

@vertex
fn fullscreen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let corner = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(corner * 2. - 1., 0., 1.);
}

struct Resolved {
    @location(0) color: vec4f,
    @location(1) velocity: vec4f,
    @builtin(frag_depth) depth: f32,
}

@fragment
fn resolve(@builtin(position) pixel: vec4f) -> Resolved {
    let pos = vec2i(pixel.xy);
    let count = textureNumSamples(colors);
    var rgb = vec3f(0.);
    var velocity = vec2f(0.);
    var covered = 0.;
    var nearest = 1.;
    for (var i = 0u; i < count; i++) {
        let z = textureLoad(depths, pos, i32(i));
        if z < 1. {
            rgb += textureLoad(colors, pos, i32(i)).rgb;
            velocity += textureLoad(motion, pos, i32(i)).xy;
            nearest = min(nearest, z);
            covered += 1.;
        }
    }
    if covered == 0. { discard; }
    let weight = 1. / f32(count);
    let alpha = covered * weight;
    return Resolved(vec4f(rgb * weight, alpha), vec4f(velocity * weight, 0., alpha), nearest);
}
