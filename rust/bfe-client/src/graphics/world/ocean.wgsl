// OceanSurface and EnhancedOcean. Both views share the snapped grid,
// material, surface clock and spray anchors. Rasterization is per eye.
struct Ocean {
    grid: vec4f,        // XZ offset, width, cell size
    wind: vec4f,        // direction, amplitude, storm strength
    tiles: vec4f,       // MainTexture and FoamTexture tiling
    flow: vec4f,        // undivided velocity, rain ripples, storm material
    color: vec4f,       // dry scatter and reflection amount, or storm haze
    fog: vec4f,         // even Classic fog, as the 2005 game draws it
    origin_time: vec4f, // snapped X, sea level, snapped Z, ocean time
    previous: vec4f,    // last snapped XZ and ocean time, panorama ready
    eyes: vec4f,        // current and previous centre-eye XZ
    lightning: vec4f,   // world position, flash
}
@group(1) @binding(0) var<uniform> ocean: Ocean;
@group(1) @binding(1) var cells: texture_2d<f32>;

// Group two has a distinct layout for each material and for the spray.
// When a mod owns the sky the storm sea has no panorama. In that case
// previous.w is zero and we use the procedural cloud fallback.
@group(2) @binding(0) var opaque_depth: texture_depth_2d;
@group(2) @binding(1) var linear_sampler: sampler;
@group(2) @binding(2) var water_map: texture_2d<f32>;
@group(2) @binding(3) var foam_map: texture_2d<f32>;
@group(2) @binding(4) var sky_probe: texture_cube<f32>;
@group(2) @binding(5) var cloud_map: texture_2d<f32>;

const TAU = 6.2831853;

fn unit(v: vec3f) -> vec3f {
    return v * inverseSqrt(max(dot(v, v), 1e-12));
}

fn wet(p: vec2f) -> bool {
    let uv = (p + ocean.grid.xy) / ocean.grid.z;
    if any(uv < vec2f(0.)) || any(uv >= vec2f(1.)) { return false; }
    let texel = vec2i(uv * vec2f(textureDimensions(cells)));
    return textureLoad(cells, texel, 0).r >= .5;
}

fn raster(clip: vec4f) -> vec4f {
    return vec4f(clip.xy + camera.sample_offset.xy * clip.w, (clip.z + clip.w) * .5, clip.w);
}

struct Surface {
    @builtin(position) position: vec4f,
    @location(0) world: vec3f,
    @location(1) rest_depth: vec3f,
    @location(2) normal_crest: vec4f,
    @location(3) current: vec4f,
    @location(4) previous: vec4f,
}

fn project(world: vec3f, old: vec3f, rest: vec2f, normal_crest: vec4f) -> Surface {
    let view = camera.view * vec4f(world, 1.);
    let current = camera.projection * view;
    let previous = camera.previous_projection * camera.previous_view * vec4f(old, 1.);
    return Surface(raster(current), world, vec3f(rest, -view.z), normal_crest, current, previous);
}

struct Pixel {
    @location(0) color: vec4f,
    @location(1) motion: vec2f,
}

fn pixel(v: Surface, color: vec3f) -> Pixel {
    let now = v.current.xy / max(v.current.w, 1e-6);
    let then = v.previous.xy / max(v.previous.w, 1e-6);
    let motion = select(vec2f(0.), (now - then) * vec2f(.5, -.5), v.previous.w > 0.);
    return Pixel(vec4f(color, 1.), motion);
}

fn classic_wave(p: vec2f, t: f32) -> f32 {
    let wind = ocean.wind.xy;
    let across = vec2f(-wind.y, wind.x);
    return sin(dot(p, wind) * .18 - t * 1.7) * .65
         + sin(dot(p, across) * .29 + t * 1.3) * .24
         + sin(dot(p, normalize(wind + across)) * .43 - t * 2.) * .11;
}

fn classic_height(p: vec2f, local: vec2f, t: f32) -> f32 {
    let detail = 1. - smoothstep(100., 250., max(abs(local.x), abs(local.y)));
    return classic_wave(p, t) * ocean.wind.z * detail;
}

@vertex
fn classic(@location(0) position: vec3f) -> Surface {
    let rest = ocean.origin_time.xyz + position;
    let h = classic_height(rest.xz, position.xz, ocean.origin_time.w);
    let last = classic_height(rest.xz, rest.xz - ocean.previous.xy, ocean.previous.z);
    return project(rest + vec3f(0., h, 0.), rest + vec3f(0., last, 0.), rest.xz, vec4f(0.));
}

@fragment
fn textured(v: Surface) -> Pixel {
    let t = ocean.origin_time.w;
    let uv = v.world.xz / ocean.grid.w;
    let drift = ocean.flow.xy * t;
    let tile = uv * ocean.tiles.xy;
    let bias = camera.sample_offset.z;
    let a = textureSampleBias(water_map, linear_sampler, tile + drift, bias).rgb;
    let b = textureSampleBias(water_map, linear_sampler, tile * 1.63 - drift * .73, bias).rgb;
    let foam = textureSampleBias(foam_map, linear_sampler, uv * ocean.tiles.zw - drift, bias).rgb;
    // Point-test displaced XZ after the implicit derivatives, ahead of
    // slope and glint work. The occupancy grid includes patch cells.
    if !wet(v.world.xz) { discard; }
    let h = classic_wave(v.world.xz, t);
    let slope = vec2f(classic_wave(v.world.xz + vec2f(.2, 0.), t) - h,
                      classic_wave(v.world.xz + vec2f(0., .2), t) - h) * ocean.wind.z / .2;
    let n = normalize(vec3f(-slope.x, 1., -slope.y));
    let view = unit(camera.eye_time.xyz - v.world);
    let light = unit(-camera.sun.xyz);
    let fresnel = pow(1. - clamp(dot(n, view), 0., 1.), 4.);
    var color = mix(a, b, .35) * (.8 + .4 * max(n.y, 0.)) + vec3f(.065, .085, .11) * fresnel;
    color = mix(color, foam, smoothstep(.58, .93, h) * .16);
    color += camera.sunlight.rgb * pow(max(dot(n, unit(view + light)), 0.), 48.) * .2;
    let fog = camera.fog_range_lights.xy;
    if fog.y > fog.x {
        let even = clamp((v.rest_depth.z - fog.x) / (fog.y - fog.x), 0., 1.);
        let amount = select(smoothstep(fog.x, fog.y, v.rest_depth.z), even, ocean.fog.x > .5);
        color = mix(color, camera.fog.rgb, amount);
    }
    return pixel(v, color);
}

// The three-dimensional offset, tangent basis and compression are driven
// by the same five swells as the spray at the instant of its emission.
struct Waves {
    offset: vec3f,
    dx: vec3f,
    dz: vec3f,
    compression: f32,
}

fn swell(w: ptr<function, Waves>, p: vec2f, t: f32, spacing: f32,
         dir: vec2f, wavelength: f32, amplitude: f32, steepness: f32) {
    let k = TAU / wavelength;
    let phase = k * dot(dir, p) - sqrt(9.81 * k) * t;
    let resolved = 1. - smoothstep(wavelength * .18, wavelength * .5, spacing);
    let a = amplitude * ocean.wind.w * resolved;
    let q = steepness * ocean.wind.w * resolved;
    let s = sin(phase);
    let c = cos(phase);
    (*w).offset += vec3f(dir.x * q / k * c, a * s, dir.y * q / k * c);
    let cross_slope = -dir.x * dir.y * q * s;
    (*w).dx += vec3f(-dir.x * dir.x * q * s, dir.x * k * a * c, cross_slope);
    (*w).dz += vec3f(cross_slope, dir.y * k * a * c, -dir.y * dir.y * q * s);
    (*w).compression += q * s;
}

fn sea(p: vec2f, t: f32, eye: vec2f) -> Waves {
    let wind = ocean.wind.xy;
    let across = vec2f(-wind.y, wind.x);
    let radius = distance(p, eye);
    let spacing = mix(3., radius * .05, smoothstep(170., 210., radius));
    var w: Waves;
    w.dx.x = 1.;
    w.dz.z = 1.;
    swell(&w, p, t, spacing, wind, 78., 3.2, .28);
    swell(&w, p, t, spacing, normalize(wind + across * .52), 43., 1.9, .23);
    swell(&w, p, t, spacing, normalize(wind - across * .65), 27., 1.05, .17);
    swell(&w, p, t, spacing, normalize(wind + across * 1.3), 15., .52, .095);
    swell(&w, p, t, spacing, normalize(wind - across * .3), 8.1, .23, .045);
    return w;
}

fn skirt(local: vec2f) -> f32 {
    return 1. - smoothstep(1400., 3500., length(local));
}

@vertex
fn enhanced(@location(0) position: vec3f) -> Surface {
    let rest = ocean.origin_time.xyz + position;
    let w = sea(rest.xz, ocean.origin_time.w, ocean.eyes.xy);
    let world = rest + w.offset * skirt(position.xz);
    var old = world;
    if ocean.origin_time.w != ocean.previous.z || any(ocean.eyes.xy != ocean.eyes.zw) {
        let before = sea(rest.xz, ocean.previous.z, ocean.eyes.zw);
        old = rest + before.offset * skirt(rest.xz - ocean.previous.xy);
    }
    let normal = unit(cross(w.dz, w.dx));
    return project(world, old, rest.xz, vec4f(normal, w.compression));
}

fn hash(p: vec2f) -> f32 {
    return fract(sin(dot(p, vec2f(127.1, 311.7))) * 43758.5453);
}

fn noise(p: vec2f) -> f32 {
    let i = floor(p);
    let t = fract(p);
    let f = t * t * (3. - 2. * t);
    return mix(mix(hash(i), hash(i + vec2f(1., 0.)), f.x),
               mix(hash(i + vec2f(0., 1.)), hash(i + 1.), f.x), f.y);
}

// Two independently timed droplet grids. Use an increasing smoothstep
// and its complement for the ring's reversed falloff.
fn rain(p: vec2f, t: f32) -> vec2f {
    var slope = vec2f(0.);
    for (var layer = 0; layer < 2; layer++) {
        let q = p * select(1.7, 2.9, layer != 0) + f32(layer) * 17.3;
        let cell = floor(q);
        let h = hash(cell);
        let age = fract(t * (1.1 + h * .6) + h * 7.3);
        let center = vec2f(hash(cell + 3.1), hash(cell + 7.7)) - .5;
        let delta = fract(q) - .5 - center * .6;
        let r = length(delta);
        let ring = sin(clamp((r - age * .45) * 38., -3.14159, 0.))
                 * (1. - age) * (1. - smoothstep(.3, .5, r));
        slope += delta / max(r, .001) * ring * .35;
    }
    return slope;
}

struct WaterLight {
    view: vec3f,
    normal: vec3f,
    reflection: vec3f,
    fresnel: f32,
    distance_to_eye: f32,
    crest: f32,
}

fn lighting(v: Surface) -> WaterLight {
    let p = v.rest_depth.xy;
    let t = ocean.origin_time.w;
    let wind = ocean.wind.xy;
    let across = vec2f(-wind.y, wind.x);
    let delta = camera.eye_time.xyz - v.world;
    let d = length(delta);
    let view = unit(delta);
    var ripple = vec2f(0.);
    if d < 550. {
        ripple = (vec2f(noise(p * .65 - wind * t * .8),
                        noise(p * .83 + across * 7.4 - wind * t * .9)) - .5) * .22;
        if ocean.flow.w == 0. { ripple *= mix(.4, 1., ocean.wind.w); }
        if ocean.flow.z > 0. && d < 45. {
            ripple += rain(p, t) * ocean.flow.z * (1. - smoothstep(12., 45., d));
        }
        ripple *= 1. - smoothstep(90., 550., d);
    }
    let n = unit(v.normal_crest.xyz + vec3f(ripple.x, 0., ripple.y));
    let fresnel = .02 + .98 * pow(1. - clamp(dot(n, view), 0., 1.), 5.);
    return WaterLight(view, n, reflect(-view, n), fresnel, d,
                      smoothstep(.04, .55, v.normal_crest.w));
}

fn transmission(v: Surface, l: WaterLight, light: vec3f) -> f32 {
    let back = .5 - .5 * dot(light, v.normal_crest.xyz);
    return pow(max(dot(light, -l.view) * .5 + .5, 0.), 3.) * (back * back) * l.crest;
}

fn glint(l: WaterLight) -> vec3f {
    let half_vector = unit(l.view + unit(-camera.sun.xyz));
    return camera.sunlight.rgb * pow(max(dot(l.normal, half_vector), 0.), 96.);
}

// Evaluate derivatives with the full pixel quad before discarding dry
// cells. The pattern follows the rest surface and moves in the wind.
fn cap_edges(v: Surface) -> vec2f {
    let wind = ocean.wind.xy;
    let across = vec2f(-wind.y, wind.x);
    let drift = v.rest_depth.xy - wind * ocean.origin_time.w * .65;
    let uv = vec2f(dot(drift, wind) * .55, dot(drift, across) * 1.1);
    let turbulence = noise(uv) * .5 + noise(uv * 2.7 + 3.1) * .3 + noise(uv * 6.1 - 1.7) * .2;
    return vec2f(turbulence, max(fwidth(turbulence), .03));
}

// Break compressed crests into connected patches and trailing streaks.
fn whitecaps(v: Surface, edges: vec2f) -> f32 {
    let wind = ocean.wind.xy;
    let across = vec2f(-wind.y, wind.x);
    let p = v.rest_depth.xy;
    let t = ocean.origin_time.w;
    let drift = p - wind * t * .65;
    let breakup = noise(drift * .11) * .65 + noise(drift * .39) * .35;
    let crest = v.normal_crest.w;
    let coverage = smoothstep(.2, .6, crest + (breakup - .5) * .3);
    let foam = smoothstep(1. - coverage - edges.y, 1.12 - coverage + edges.y, edges.x);
    let streak_uv = vec2f(dot(p, wind) / 30. - t * .22, dot(p, across) / 3.2);
    let streak = noise(streak_uv) * .6 + noise(streak_uv * vec2f(2.3, 3.1) + 5.2) * .4;
    let trail = smoothstep(.06, .3, crest) * smoothstep(.56, .8, streak) * smoothstep(.3, .65, breakup);
    return clamp(max(foam, trail * .5), 0., 1.) * .95;
}

@fragment
fn dry(v: Surface) -> Pixel {
    let l = lighting(v);
    let r = l.reflection;
    // Probe cameras retain the game's original winding. Mirror cube Y
    // (including the two pole layers) to account for top-left render targets.
    let sky = textureSampleBias(sky_probe, linear_sampler, vec3f(r.x, -abs(r.y), r.z), 2.).rgb;
    let horizon = textureSample(sky_probe, linear_sampler, normalize(vec3f(-l.view.x, -.03, -l.view.z))).rgb;
    let edges = cap_edges(v);
    if !wet(v.world.xz) { discard; }
    let sun = unit(-camera.sun.xyz);
    let through = transmission(v, l, sun);
    let lit = camera.ambient.rgb + camera.sunlight.rgb * max(dot(l.normal, sun), 0.);
    let scatter = ocean.color.rgb * lit
        + ocean.color.rgb * camera.sunlight.rgb * (through * 1.6 + l.crest * .22) * 2.;
    var color = mix(scatter, sky * ocean.color.w, l.fresnel) + glint(l) * .45;
    color = mix(color, lit * 1.1, whitecaps(v, edges));
    return pixel(v, mix(color, horizon, 1. - exp(-l.distance_to_eye * .0005)));
}

fn storm_reflection(r: vec3f) -> vec3f {
    let y = clamp(abs(r.y), 0., 1.);
    if ocean.previous.w > .5 {
        var longitude = 0.;
        if dot(r.xz, r.xz) > 1e-12 { longitude = atan2(r.x, r.z); }
        let uv = vec2f(longitude / TAU + .5, asin(y) / 1.5707963);
        return textureSampleLevel(cloud_map, linear_sampler, uv, 0.).rgb;
    }
    // A mod can take ownership of only the sky. The storm sea still moves.
    let clouds = noise(r.xz / (y + .3) * 2. + ocean.wind.xy * ocean.origin_time.w * .018);
    let sky = mix(vec3f(.025, .04, .065), vec3f(.18, .24, .30), clouds);
    return mix(ocean.color.rgb, sky, smoothstep(0., .65, y));
}

@fragment
fn storm(v: Surface) -> Pixel {
    let edges = cap_edges(v);
    if !wet(v.world.xz) { discard; }
    let l = lighting(v);
    let strike = unit(ocean.lightning.xyz - v.world);
    let flash = ocean.lightning.w;
    let low_sky = normalize(vec3f(-ocean.wind.x, .38, -ocean.wind.y));
    let through = transmission(v, l, unit(mix(low_sky, strike, flash)));
    let up = max(dot(l.normal, normalize(vec3f(-.3, 1., .15))), 0.);
    let scatter = vec3f(.03, .058, .068) * (.55 + .45 * up)
        + vec3f(.04, .19, .17) * (through * 1.6 + l.crest * .22) * (1. + flash * 3.);
    var color = mix(scatter, storm_reflection(l.reflection), l.fresnel);
    color += vec3f(.36, .48, .61) * flash * (.05 + pow(max(dot(l.reflection, strike), 0.), 22.) * .7);
    color += glint(l) * .18;
    let foam = vec3f(.78, .85, .88) * (.65 + .35 * up) + vec3f(.3, .38, .45) * flash;
    color = mix(color, foam, whitecaps(v, edges));
    return pixel(v, mix(color, ocean.color.rgb, 1. - exp(-l.distance_to_eye * .0016)));
}

struct Spray {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) alpha_depth_mist: vec3f,
}

@vertex
fn spray(@location(0) position: vec3f, @location(1) seed: vec4f) -> Spray {
    let mist = step(.78, seed.w);
    let eye = ocean.eyes.xy;
    let t = ocean.origin_time.w;
    let cell = floor(eye / 24.) * 24. + (seed.xy - .5) * 720.;
    let anchor = floor(cell / 24.) * 24.;
    let life = mix(2.4, 9., mist);
    let age = fract(t / life + hash(anchor) * 19.);
    let wave = sea(anchor, t - age * life, eye);
    let drift = ocean.wind.xy * age * mix(14., 32., mist);
    let lift = mix(1. + age * 9. - age * age * 5., 3. + age * 2., mist);
    let world = vec3f(anchor.x, ocean.origin_time.y, anchor.y)
              + wave.offset + vec3f(drift.x, lift, drift.y);
    let fade = smoothstep(0., .13, age) * (1. - smoothstep(.35, 1., age));
    let edge = 1. - smoothstep(260., 345., distance(anchor, eye));
    let density = mix(smoothstep(.27, .46, wave.compression) * .46, .09, mist);
    let alpha = fade * edge * density * ocean.wind.w;
    // Suppress an entire invisible instance before it covers any pixels.
    if alpha < .002 || (mist > .5 && ocean.flow.w == 0.) || !wet(world.xz) {
        return Spray(vec4f(2., 2., 2., 1.), vec2f(0.), vec3f(0.));
    }
    let size = mix(vec2f(3. + age * 10., 2. + age * 7.), vec2f(35., 7.), mist);
    let view = camera.view * vec4f(world, 1.) + vec4f(position.xy * size, 0., 0.);
    return Spray(raster(camera.projection * view), position.xy * .5 + .5, vec3f(alpha, -view.z, mist));
}

@fragment
fn droplets(v: Spray) -> @location(0) vec4f {
    let t = ocean.origin_time.w;
    let q = v.uv * 2. - 1.;
    let cloud = noise(vec2f(v.uv.x * 3. - t * .6, v.uv.y * 11.)) * .55
              + noise(vec2f(v.uv.x * 7. - t * .9, v.uv.y * 23.) + 3.7) * .45;
    var alpha = (1. - smoothstep(.1, 1., dot(q, q))) * smoothstep(.42, .8, cloud)
              * v.alpha_depth_mist.x * .75;
    let depth = v.alpha_depth_mist.y;
    if camera.effects.x > .5 {
        let ndc = textureLoad(opaque_depth, vec2i(v.position.xy), 0) * 2. - 1.;
        let p = camera.projection;
        let denom = ndc * p[2].w - p[2].z;
        if abs(denom) > 1e-7 {
            let z = (ndc * p[3].w - p[3].z) / denom;
            alpha *= clamp((z - depth) / 1.5, 0., 1.);
        }
    }
    alpha *= exp(-depth * .0015);
    if alpha < .002 { discard; }
    let color = mix(vec3f(.6, .68, .72), ocean.color.rgb, v.alpha_depth_mist.z * .55);
    return vec4f(color, alpha);
}
