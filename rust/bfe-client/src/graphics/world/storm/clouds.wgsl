// effects/storm-clouds-s0. This pass has its own frame in place of the
// camera. The first panorama row is the horizon, the last is the zenith.
struct Clouds {
    eye_time: vec4f,
    wind_texel: vec4f,
}
@group(0) @binding(1) var<uniform> clouds: Clouds;
@group(0) @binding(2) var repeat_noise: sampler;
@group(0) @binding(3) var volume_noise: texture_3d<f32>;

@vertex
fn cloud_vertex(@builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
    return vec4f(screen_corner(id), 0., 1.);
}

fn field(p: vec3f) -> f32 {
    let drift = clouds.wind_texel.xy * clouds.eye_time.w * 7.;
    let q = (p - vec3f(drift.x, 0., drift.y)) * .000065;
    let shape = textureSampleLevel(volume_noise, repeat_noise, q, 0.).r * .58
              + textureSampleLevel(volume_noise, repeat_noise, q * 2.03, 0.).r * .28
              + textureSampleLevel(volume_noise, repeat_noise, q * 4.11, 0.).r * .14;
    let height = (p.y - 180.) / 460.;
    let envelope = smoothstep(0., .18, height) * (1. - smoothstep(.65, 1., height));
    return max(0., shape - .48) * envelope * 5.5;
}

@fragment
fn cloud_fragment(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let uv = pixel.xy * clouds.wind_texel.zw;
    let azimuth = (uv.x - .5) * TAU;
    let elevation = uv.y * HALF_PI;
    let ray = vec3f(sin(azimuth) * cos(elevation), sin(elevation), cos(azimuth) * cos(elevation));
    if ray.y < .015 { return vec4f(HAZE, 0.); }

    let eye = clouds.eye_time.xyz;
    let start = max(0., (180. - eye.y) / ray.y);
    let end = min(max(0., (640. - eye.y) / ray.y), 11000.);
    let stride = max(1., (end - start) / 28.);
    // Fixed per-ray phase, independent of temporal camera jitter.
    let jitter = fract(sin(dot(pixel.xy, vec2f(12.9898, 78.233))) * 43758.5453);
    var transmission = 1.;
    var color = vec3f(0.);
    for (var i = 0u; i < 28u; i++) {
        let p = eye + ray * (start + (f32(i) + jitter) * stride);
        let density = field(p);
        if density > .005 {
            let light = exp(-field(p + vec3f(-80., 130., 60.)) * 2.7);
            let top = clamp((p.y - 180.) / 460., 0., 1.);
            let cloud = mix(vec3f(.012, .018, .03), vec3f(.26, .32, .39),
                            pow(light, 1.7) * .72 + top * .18);
            let opacity = 1. - exp(-density * stride * .022);
            color += transmission * opacity * cloud;
            transmission *= 1. - opacity;
            if transmission < .015 { break; }
        }
    }
    let sky = mix(HAZE, vec3f(.028, .042, .065), smoothstep(0., .7, ray.y));
    color += transmission * sky;
    let fog = 1. - exp(-start * .00014);
    return vec4f(mix(color, HAZE, fog), 1. - transmission);
}
