// The particle-cpu instance layout, with the original flipbook UV convention.
// Only framebuffer and depth coordinates have a top-left origin.
struct Particle {
    @location(0) center: vec3f,
    @location(1) color: vec4f,
    @location(2) shape: vec4f,
    @location(3) axis: vec3f,
    @location(4) axis2: vec3f,
    @location(5) frame: vec4f,
}
@group(1) @binding(0) var<uniform> settings: vec4f;
@group(1) @binding(1) var mask_sampler: sampler;
@group(1) @binding(2) var mask_image: texture_2d<f32>;

@group(2) @binding(0) var scene: texture_2d<f32>;
@group(2) @binding(1) var screen_sampler: sampler;
@group(2) @binding(2) var opaque_depth: texture_depth_2d;
@group(2) @binding(3) var haze_field: texture_2d<f32>;

fn corner_at(id: u32) -> vec2f {
    return array<vec2f, 6>(vec2f(-1., -1.), vec2f(1., -1.), vec2f(1., 1.),
                           vec2f(-1., -1.), vec2f(1., 1.), vec2f(-1., 1.))[id];
}

fn rotate_corner(corner: vec2f, angle: f32) -> vec2f {
    let c = cos(angle);
    let s = sin(angle);
    return vec2f(c * corner.x - s * corner.y, s * corner.x + c * corner.y);
}

fn project(eye: vec4f) -> vec4f {
    let clip = camera.projection * eye;
    return vec4f(clip.xy + camera.sample_offset.xy * clip.w, .5 * (clip.z + clip.w), clip.w);
}

fn screen_uv(clip: vec4f) -> vec2f {
    return clip.xy / max(clip.w, 1e-5) * vec2f(.5, -.5) + .5;
}

fn near_fade(depth: f32, size: f32) -> f32 {
    if size <= 0. { return 1.; }
    return clamp((depth - 1.) / (2. * size), 0., 1.);
}

struct BlurVertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) shifted: vec4f,
}

@vertex
fn blur_particle(p: Particle, @builtin(vertex_index) id: u32) -> BlurVertex {
    let corner = corner_at(id);
    let size = p.shape.x;
    var uv = .5 * corner + .5;
    let raw = clamp(p.color.a, 0., 1.);
    let inverse = 1. - raw;
    // The game's nonlinear opacity curve and 2x boost precede the eye fade.
    var alpha = min(1. - inverse * inverse + raw, 1.);
    var eye: vec4f;
    var shift = vec2f(0.);
    if p.shape.w > 1.5 {
        let world = p.center + p.axis * (corner.x * size) + p.axis2 * (corner.y * size);
        eye = camera.view * vec4f(world, 1.);
    } else if p.shape.w > .5 {
        let head = uv.y;
        let dir = normalize(p.axis + vec3f(0., 1e-6, 0.));
        eye = camera.view * vec4f(p.center - dir * ((1. - head) * p.shape.z), 1.);
        let along = normalize((camera.view * vec4f(dir, 0.)).xyz);
        let side = normalize(cross(along, normalize(eye.xyz)) + vec3f(1e-6, 0., 0.));
        eye += vec4f(side * corner.x * size * mix(p.axis2.x, 1., head), 0.);
        uv = vec2f(1. - head, uv.x);
    } else {
        eye = camera.view * vec4f(p.center, 1.);
        if -eye.z <= 1. || size == 0. {
            return BlurVertex(vec4f(2., 2., 2., 1.), vec2f(0.), vec4f(0.), vec4f(1.));
        }
        alpha *= near_fade(-eye.z, size);
        let offset = rotate_corner(corner, p.shape.y);
        eye += vec4f(offset * size, 0., 0.);
        shift = offset * (2. * settings.x);
    }
    return BlurVertex(project(eye), p.frame.xy + uv * p.frame.zw, vec4f(p.color.rgb, alpha),
                      project(eye + vec4f(shift, 0., 0.)));
}

@fragment
fn refraction(v: BlurVertex) -> @location(0) vec4f {
    let alpha = textureSample(mask_image, mask_sampler, v.uv).a * v.color.a;
    if alpha < .002 { discard; }
    let size = vec2f(textureDimensions(scene));
    let copy_lod = log2(max(max(size.x, size.y) / 256., 1.));
    let lod = max(copy_lod, max(settings.y, 0.));
    let uv = clamp(screen_uv(v.shifted), vec2f(0.), vec2f(1.));
    let color = textureSampleLevel(scene, screen_sampler, uv, lod).rgb;
    return vec4f(color * v.color.rgb, alpha);
}

struct HeatVertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) corner: vec2f,
    @location(2) world: vec3f,
    @location(3) clip: vec4f,
    @location(4) scale: vec2f,
    @location(5) depth: f32,
    @location(6) soft_distance: f32,
    @location(7) alpha: f32,
}

@vertex
fn heat_particle(p: Particle, @builtin(vertex_index) id: u32) -> HeatVertex {
    let corner = corner_at(id);
    let size = p.shape.x;
    let eye = camera.view * vec4f(p.center, 1.);
    let depth = -eye.z;
    let lens = vec2f(camera.projection[0].x, camera.projection[1].y);
    let shown = smoothstep(.004, .013, size * lens.y / max(depth, .01));
    if depth <= 1. || size <= 0. || shown <= 0. {
        var hidden: HeatVertex;
        hidden.position = vec4f(2., 2., 2., 1.);
        return hidden;
    }
    let offset = rotate_corner(corner, p.shape.y) * size;
    let world = p.center + (transpose(camera.view) * vec4f(offset, 0., 0.)).xyz;
    let clip = project(eye + vec4f(offset, 0., 0.));
    let uv = p.frame.xy + (.5 * corner + .5) * p.frame.zw;
    // From an eye-space metre to an offset in top-left scene UVs.
    let scale = lens * vec2f(.5, -.5) / depth;
    return HeatVertex(clip, uv, corner, world, clip, scale, depth, clamp(size * .6, .04, .6),
                      p.color.a * near_fade(depth, size) * shown);
}

// Invert this eye's GL projection after the WebGPU clip-depth conversion.
// Use the nearest opaque texel and clamp both axes at the displaced edges.
fn surface_at(uv: vec2f) -> f32 {
    let size = vec2i(textureDimensions(opaque_depth));
    let pixel = clamp(vec2i(uv * vec2f(size)), vec2i(0), size - 1);
    let z = textureLoad(opaque_depth, pixel, 0) * 2. - 1.;
    let p = camera.projection;
    let denominator = z * p[2].w - p[2].z;
    if abs(denominator) < 1e-7 { return 1e8; }
    return (z * p[3].w - p[3].z) / denominator;
}

fn lattice(cell: vec3f) -> f32 {
    // GLSL mod wraps negative world cells into [0,256), unlike remainder.
    let wrapped = cell - 256. * floor(cell / 256.);
    return fract(sin(dot(wrapped, vec3f(127.1, 311.7, 74.7))) * 43758.5453);
}

// Analytic gradient of the quintic interpolation of eight lattice corners.
fn haze_slope(x: vec3f) -> vec3f {
    let cell = floor(x);
    let w = x - cell;
    let u = w * w * w * (w * (w * 6. - 15.) + 10.);
    let du = 30. * w * w * (w * (w - 2.) + 1.);
    let a = lattice(cell);
    let b = lattice(cell + vec3f(1., 0., 0.));
    let c = lattice(cell + vec3f(0., 1., 0.));
    let d = lattice(cell + vec3f(1., 1., 0.));
    let e = lattice(cell + vec3f(0., 0., 1.));
    let f = lattice(cell + vec3f(1., 0., 1.));
    let g = lattice(cell + vec3f(0., 1., 1.));
    let h = lattice(cell + vec3f(1., 1., 1.));
    let kxy = a - b - c + d;
    let kyz = a - c - e + g;
    let kzx = a - b - e + f;
    let kxyz = b + c - a - d + e - f - g + h;
    return du * vec3f(
        b - a + kxy * u.y + kzx * u.z + kxyz * u.y * u.z,
        c - a + kxy * u.x + kyz * u.z + kxyz * u.x * u.z,
        e - a + kyz * u.y + kzx * u.x + kxyz * u.x * u.y);
}

@fragment
fn accumulate(v: HeatVertex) -> @location(0) vec4f {
    let mask = textureSample(mask_image, mask_sampler, v.uv).a;
    let rim = dot(v.corner, v.corner);
    if rim >= 1. { discard; }
    let shape = (1. - rim) * (1. - rim) * (.6 + .4 * mask);
    let surface = surface_at(screen_uv(v.clip));
    let strength = v.alpha * shape * smoothstep(0., v.soft_distance, surface - v.depth);
    if strength < .002 { discard; }

    // Both octaves rise through world space on the shared battle clock.
    let time = camera.eye_time.w;
    let at = v.world * 2.3;
    let climb = time * 1.6 * 2.3;
    let slope = haze_slope(at - vec3f(0., climb, 0.))
        + .35 * haze_slope(at * 2.6 + vec3f(time * 4.1, -climb * 3.4, time * 3.3));
    let gradient = (camera.view * vec4f(slope, 0.)).xy;
    let bend = gradient * (settings.x * 1.4 * min(1., v.depth / 12.)) * v.scale;
    return vec4f(bend * strength, v.depth * strength, strength);
}

@vertex
fn fullscreen(@builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((id << 1u) & 2u), f32(id & 2u));
    return vec4f(uv * 2. - 1., 0., 1.);
}

@fragment
fn composite(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let size = vec2f(textureDimensions(scene));
    let uv = pixel.xy / size;
    let field = textureSampleLevel(haze_field, screen_sampler, uv, 0.);
    if field.a < .004 { discard; }
    let air = field.b / field.a;
    let slack = .05 + .01 * air;
    // Test before and after displacement at full resolution. A foreground
    // edge neither moves nor bleeds into the background as the air bends.
    let clear = smoothstep(air - slack, air, surface_at(uv));
    let strength = (1. - exp(-1.6 * field.a)) * clear;
    if strength < .004 { discard; }
    var bend = field.rg / field.a * strength;
    bend *= min(1., .012 * size.y / max(length(bend * size), 1e-4));
    let behind = smoothstep(air - slack, air, surface_at(uv + bend));
    let color = textureSampleLevel(scene, screen_sampler, uv + bend * behind, settings.y * strength).rgb;
    let warmth = mix(vec3f(1.), vec3f(1., .965, .92), strength);
    return vec4f(color * warmth, 1.);
}
