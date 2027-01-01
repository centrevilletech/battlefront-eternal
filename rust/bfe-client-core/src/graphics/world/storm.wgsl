// effects/storm-sky-s0, storm-horizon-blended-s2, storm-lightning-s2 and
// ocean-haze-s1. All scene entry points use the actual camera of this eye.
const HAZE = vec3f(.065, .085, .11);
const TAU = 6.2831853;
const HALF_PI = 1.5707963;
const FLASH = vec3f(.52, .64, .8);

@group(1) @binding(0) var<uniform> lightning: vec4f;
@group(1) @binding(1) var sky_sampler: sampler;
@group(1) @binding(2) var panorama: texture_2d<f32>;
// The mesh keeps the ordinary map texture, sampler and mip chain.
@group(2) @binding(1) var layer_sampler: sampler;
@group(2) @binding(2) var artwork: texture_2d<f32>;

fn screen_corner(id: u32) -> vec2f {
    return vec2f(f32(id & 1u), f32(id >> 1u)) * 4. - 1.;
}

struct Sky {
    @builtin(position) position: vec4f,
    @location(0) ray: vec3f,
    @location(1) uv: vec2f,
    @location(2) current: vec4f,
    @location(3) previous: vec4f,
}
struct Pixel {
    @location(0) color: vec4f,
    @location(1) velocity: vec2f,
}

fn motion(v: Sky) -> vec2f {
    if v.previous.w <= 0. { return vec2f(0.); }
    let now = v.current.xy / max(v.current.w, 1e-6);
    let then = v.previous.xy / max(v.previous.w, 1e-6);
    // A turn can bring the previous camera plane through the image. Keep
    // off-screen history off-screen without overflowing RG16Float.
    let limit = vec2f(65504.);
    return clamp((now - then) * vec2f(.5, -.5), -limit, limit);
}

@vertex
fn sky_vertex(@builtin(vertex_index) id: u32) -> Sky {
    let raster = screen_corner(id);
    let ndc = raster - camera.sample_offset.xy;
    let p = camera.projection;
    // Inverse of an off-axis perspective lens at view Z = -1. The dome
    // follows translation, so the current and previous views use rotation only.
    let tangent = (ndc + p[2].xy) / vec2f(p[0].x, p[1].y);
    let basis = mat3x3f(camera.view[0].xyz, camera.view[1].xyz, camera.view[2].xyz);
    let ray = transpose(basis) * vec3f(tangent, -1.);
    let old = camera.previous_projection * camera.previous_view * vec4f(ray, 0.);
    return Sky(vec4f(raster, 1., 1.), ray, vec2f(0.), vec4f(ndc, 1., 1.), old);
}

@fragment
fn sky_fragment(v: Sky) -> Pixel {
    let ray = normalize(v.ray);
    var azimuth = 0.;
    if dot(ray.xz, ray.xz) > 1e-18 { azimuth = atan2(ray.x, ray.z); }
    let uv = vec2f(azimuth / TAU + .5, asin(clamp(ray.y, 0., 1.)) / HALF_PI);
    let cloud = textureSampleLevel(panorama, sky_sampler, uv, 0.);
    let to_strike = lightning.xyz - camera.eye_time.xyz;
    let strike = to_strike * inverseSqrt(max(dot(to_strike, to_strike), 1e-12));
    let glow = pow(max(dot(ray, strike), 0.), 38.);
    let color = cloud.rgb + FLASH * lightning.w * (.055 + glow * (.35 + cloud.a * .7));
    return Pixel(vec4f(color, 1.), motion(v));
}

fn layer_ray(position: vec3f, follow: vec2f, eye_y: f32) -> vec3f {
    // The map's skyFollow holds the fraction and the fixed reference height.
    return position + vec3f(0., (1. - follow.x) * (follow.y - eye_y), 0.);
}

@vertex
fn horizon_vertex(@location(0) position: vec3f, @location(2) uv: vec2f,
                  @location(3) follow: vec4f) -> Sky {
    let ray = layer_ray(position, follow.xy, camera.eye_time.y);
    let prev = layer_ray(position, follow.xy, camera.previous_eye.y);
    let now = camera.projection * camera.view * vec4f(ray, 0.);
    let old = camera.previous_projection * camera.previous_view * vec4f(prev, 0.);
    // The miniature horizon has no depth test. Keep it whole even with the
    // distant scene's long near plane. Storm artwork uses its original UVs.
    let clip = vec4f(now.xy + camera.sample_offset.xy * now.w, now.w, now.w);
    return Sky(clip, ray, uv, now, old);
}

@fragment
fn horizon_fragment(v: Sky) -> Pixel {
    let texel = textureSampleBias(artwork, layer_sampler, v.uv, camera.sample_offset.z);
    if texel.a <= 0. { discard; }
    let luma = dot(texel.rgb, vec3f(.3, .59, .11));
    var color = mix(texel.rgb, vec3f(luma), .4) * vec3f(.64, .74, .88)
                + texel.rgb * smoothstep(.5, .9, luma) * .7;
    let strike = lightning.xz - camera.eye_time.xz;
    let bearing = max(dot(v.ray.xz, strike), 0.) / max(length(v.ray.xz) * length(strike), 1e-4);
    let glow = pow(bearing, 4.);
    let flash = FLASH * lightning.w;
    color += texel.rgb * flash * (.3 + glow * 1.2);
    // StormHost always uses the BLENDED program. Additive layers only
    // change the destination factor of the render pipeline.
    color = mix(color, HAZE + flash * (.055 + glow * .35), .24);
    return Pixel(vec4f(color, texel.a), motion(v));
}

fn distant(clip: vec4f) -> vec4f {
    return vec4f(clip.xy + camera.sample_offset.xy * clip.w, (clip.z + clip.w) * .5, clip.w);
}

struct Bolt {
    @builtin(position) position: vec4f,
    @location(0) edge: f32,
    @location(1) energy: f32,
}
@vertex
fn bolt_vertex(@location(0) position: vec3f, @location(1) tangent: vec3f,
               @location(2) edge: f32, @location(3) width: f32,
               @location(4) energy: f32) -> Bolt {
    let side = cross(tangent, camera.eye_time.xyz - position);
    let across = side * inverseSqrt(max(dot(side, side), 1e-12));
    let world = position + across * edge * width;
    let clip = camera.projection * camera.view * vec4f(world, 1.);
    return Bolt(distant(clip), edge, energy);
}

@fragment
fn bolt_fragment(v: Bolt) -> @location(0) vec4f {
    let a = pow(max(0., 1. - abs(v.edge)), 1.5) * lightning.w * v.energy;
    return vec4f(.72, .84, 1., a);
}

struct Haze {
    @builtin(position) position: vec4f,
    @location(0) direction: vec3f,
}
@vertex
fn haze_vertex(@location(0) direction: vec3f) -> Haze {
    // The 850 m sphere follows the eye. Remove translation, then project
    // a point so its finite depth can intersect distant terrain.
    let offset = (camera.view * vec4f(direction, 0.)).xyz;
    let clip = camera.projection * vec4f(offset, 1.);
    return Haze(distant(clip), direction);
}

@fragment
fn haze_fragment(v: Haze) -> @location(0) vec4f {
    let elevation = normalize(v.direction).y;
    return vec4f(HAZE, exp(-max(0., elevation) * 12.) * .9);
}
