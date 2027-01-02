// SkyFlyers use the existing battle material's lighting, cutout and side.
@group(1) @binding(0) var<uniform> surface: array<vec4f, 6>;
@group(1) @binding(1) var repeat_sampler: sampler;
@group(1) @binding(2) var albedo: texture_2d<f32>;
@group(2) @binding(1) var sky_sampler: sampler;
@group(2) @binding(4) var sky_cube: texture_cube<f32>;

struct Ship {
    @location(0) position: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) x: vec4f,
    @location(4) y: vec4f,
    @location(5) z: vec4f,
    @location(6) translation: vec4f,
    @location(7) look: vec4f,
    @location(8) motion: vec4f,
    @location(9) eye_reach: vec4f,
}

struct Projected {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) light: vec3f,
    @location(2) direction: vec3f,
    @location(3) @interpolate(flat) fade_haze_shown: vec3f,
    @location(4) current: vec4f,
    @location(5) previous: vec4f,
}

fn rotation(view: mat4x4f) -> mat3x3f {
    return mat3x3f(view[0].xyz, view[1].xyz, view[2].xyz);
}

@vertex
fn vertex(v: Ship) -> Projected {
    let axes = mat3x3f(v.x.xyz, v.y.xyz, v.z.xyz);
    var out: Projected;
    out.uv = v.uv;
    out.light = vec3f(1.);
    if surface[0].y == 0. {
        let n = axes * v.normal;
        let normal = n * inverseSqrt(max(dot(n, n), 1e-20));
        let sun = max(dot(normal, -camera.sun.xyz), 0.);
        out.light = clamp(camera.ambient.xyz + sun * camera.sunlight.xyz, vec3f(0.), vec3f(1.));
    }
    out.fade_haze_shown = vec3f(v.look.xy, v.motion.w);

    // Enhanced placements are already compressed around the centre eye.
    // Move the centre-to-eye baseline by that same scale for each lens.
    let centre = v.eye_reach.xyz;
    let scaled = axes * v.position + (v.translation.xyz - centre)
               + (centre - camera.eye_time.xyz) * v.look.w;
    let direction = scaled / max(v.look.w, 1e-6);
    out.direction = direction;
    let old = direction + v.motion.xyz + (camera.eye_time.xyz - camera.previous_eye.xyz);
    out.current = camera.projection * vec4f(rotation(camera.view) * scaled, 1.);
    out.previous = camera.previous_projection * vec4f(rotation(camera.previous_view) * old, 1.);

    var clip = out.current;
    clip = clip + vec4f(camera.sample_offset.xy * clip.w, 0., 0.);
    if v.look.z > .5 {
        // Order over-range ships by true distance in GL clip space, then
        // apply the same [-w,w] to [0,w] conversion as ordinary world meshes.
        let ratio = clamp(v.eye_reach.w / max(length(direction), 1e-6), 0., 1.);
        clip.z = clip.w * (.999999 - 9e-6 * ratio);
    }
    clip.z = .5 * (clip.z + clip.w);
    out.position = clip;
    return out;
}

struct Pixel {
    @location(0) color: vec4f,
    // The binary shown flag blends only the velocity attachment. Below
    // half fade, preserve the already drawn sky or terrain motion.
    @location(1) velocity: vec4f,
}

fn shade(v: Projected, front: bool, glass: bool, additive: bool) -> Pixel {
    let texel = textureSampleBias(albedo, repeat_sampler, v.uv, camera.sample_offset.z);
    // Sky cube cameras use GL's texture origin. The probe swaps its Y faces.
    // Use the original +2 mip bias before any nonuniform discard.
    let ray = normalize(v.direction * vec3f(1., -1., 1.));
    let sky = textureSampleBias(sky_cube, sky_sampler, ray, 2.).rgb;
    if !front && surface[5].x == 0. { discard; }
    // Use the material cutoff directly. A filtered 127/255 sample can
    // round above 127 when multiplied back on a Vulkan sampler.
    if texel.a < surface[0].z { discard; }
    let alpha = v.fade_haze_shown.x * select(1., texel.a, glass);
    if alpha <= 0. { discard; }
    let color = mix(texel.rgb * v.light, sky, v.fade_haze_shown.y);
    let now = v.current.xy / max(v.current.w, 1e-6);
    let then = v.previous.xy / max(v.previous.w, 1e-6);
    let speed = select(vec2f(0.), (now - then) * vec2f(.5, -.5), v.previous.w > 0.);
    let result = select(vec4f(color, alpha), vec4f(color * alpha, 1.), additive);
    return Pixel(result, vec4f(speed, 0., v.fade_haze_shown.z));
}

@fragment
fn hull(v: Projected, @builtin(front_facing) front: bool) -> Pixel {
    return shade(v, front, false, false);
}

@fragment
fn window(v: Projected, @builtin(front_facing) front: bool) -> Pixel {
    return shade(v, front, true, false);
}

@fragment
fn glow(v: Projected, @builtin(front_facing) front: bool) -> Pixel {
    return shade(v, front, false, true);
}
