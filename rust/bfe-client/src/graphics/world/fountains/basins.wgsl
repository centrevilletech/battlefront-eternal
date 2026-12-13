// Basin vertices already carry the authored world-space centers and levels.
struct Pool {
    @builtin(position) position: vec4f,
    @location(0) world: vec3f,
}

@vertex
fn basin_vertex(@location(0) world: vec3f) -> Pool {
    return Pool(project(camera.view * vec4f(world, 1.)), world);
}

fn hash2(p: vec2f) -> f32 {
    return fract(sin(dot(p, vec2f(127.1, 311.7))) * 43758.5453);
}

fn noise2(p: vec2f) -> f32 {
    let i = floor(p);
    let f = smoothstep(vec2f(0.), vec2f(1.), fract(p));
    return mix(mix(hash2(i), hash2(i + vec2f(1., 0.)), f.x),
               mix(hash2(i + vec2f(0., 1.)), hash2(i + 1.), f.x), f.y);
}

fn caustic(p: vec2f, time: f32) -> f32 {
    var i = p;
    var c = 0.;
    for (var n = 0u; n < 4u; n++) {
        let s = time * (1. - 3.5 / f32(n + 2u));
        i = p + vec2f(cos(s - i.x) + sin(s + i.y), sin(s - i.y) + cos(s + i.x));
        let scale = vec2f(sin(i.x + s), cos(i.y + s)) * 200.;
        c += 1. / max(length(p / max(abs(scale), vec2f(1e-6))), 1e-6);
    }
    return pow(clamp(1.17 - pow(c * .25, 1.4), 0., 1.), 7.);
}

fn pool_rings(p: vec2f, rate: f32) -> vec2f {
    let cell = floor(p);
    let at = cell + .2 + .6 * vec2f(hash2(cell), hash2(cell + 7.3));
    let phase = fract(water.clocks.y * rate + hash2(cell + 3.1));
    let delta = p - at;
    let d = length(delta);
    let band = d - phase * .3;
    return delta / max(d, .001) * sin(band * 60.) * exp(-band * band * 900.) * (1. - phase);
}

fn foam_lace(p: vec2f, angle: f32, d: f32, time: f32) -> f32 {
    if water.clocks.w > .5 {
        let polar = vec2f(angle / TAU * 14., d * .85 - time * .22);
        return textureSampleLevel(foam_map, repeating, polar, 0.).a * .6
             + textureSampleLevel(foam_map, repeating, polar * vec2f(2., 1.6) + .37, 0.).a * .4;
    }
    return noise2(p * 5. + vec2f(time * .28, -time * .17)) * .65 + noise2(p * 11. - time * .2) * .35;
}

struct Surface {
    slope: vec2f,
    foam: f32,
    churn: f32,
}

fn pool_surface(p: vec2f, radial: vec2f, d: f32, polygon: f32, angle: f32, low: bool) -> Surface {
    let time = water.clocks.y;
    let lace = foam_lace(p, angle, d, time);
    let patches = smoothstep(.45, .7, noise2(p * 1.6 + vec2f(time * .13, -time * .09)));
    if low {
        // Water leaving the twelve faces of the tier hits the pool
        // along the polygon. The longer outer arcs land on a circle.
        let run = polygon - FOOT;
        let line = exp(-square((run - .08) / .16));
        let band = exp(-square((d - 5.5) / .45));
        var slope = radial * sin(run * 18. - time * 7.5) * .03 * exp(-max(run, 0.) * 1.1);
        slope += (vec2f(noise2(p * 7. + time * vec2f(1.6, -1.2)),
                        noise2(p * 7.3 - time * vec2f(1.1, 1.5))) - .5) * .18 * (line + band * .7);
        slope += (pool_rings(p * 3., 1.6) + pool_rings(p * 3. + .5, 1.2)) * .08 * band;
        let carried = exp(-max(run, 0.) * 1.4);
        let foam = lace * (line * 1.6 + carried * .45 + band * .7) * (.45 + .55 * patches)
                 + line * .25 - .2;
        return Surface(slope, clamp(foam, 0., 1.), line * .7 + band * .3);
    }
    let lip = select(6., LIP, water.sky_tier.w > .5);
    let landing = exp(-square((d - 2.5) / .9)) * .9 + exp(-square(d / .55));
    var slope = (vec2f(noise2(p * 6. + time * vec2f(1.3, -1.1)),
                       noise2(p * 6.3 - time * vec2f(.9, 1.4))) - .5) * .22 * landing;
    slope += (vec2f(noise2(p * 15. - time * vec2f(.7, 1.6)),
                    noise2(p * 14. + time * vec2f(1.5, .4))) - .5) * .12 * landing;
    slope += (pool_rings(p * 3., 1.7) + pool_rings(p * 3. + .5, 1.3)) * .08 * landing;
    let waves = sin(d * 6. - time * 4.5 + noise2(p * 1.3 + time * .3) * 2.5);
    slope += radial * waves * .03 * exp(-d * .25);
    let carried = smoothstep(1.8, 2.8, d) * exp(-max(d - 2.8, 0.) * 1.2)
                + .6 * smoothstep(lip - .5, lip, polygon);
    let foam = lace * (landing * 1.1 + carried * .5) * (.35 + .65 * patches) - .22;
    return Surface(slope, clamp(foam, 0., 1.) * (1. - smoothstep(lip - .05, lip, polygon)), landing);
}

fn plume_shadow(delta: vec2f) -> f32 {
    let light = -water.sun.xyz;
    var shade = 0.;
    for (var i = 0u; i < 6u; i++) {
        let h = (f32(i) + .5) * APEX / 6.;
        let ring = length(delta + light.xz * h / max(light.y, .2));
        let radius = .6 + 1.45 * sqrt(max(2. * (APEX * .9 - h) / G, 0.));
        shade += .2 * (exp(-square((ring - radius) / .45)) + exp(-square(ring / (.15 + .05 * h))));
    }
    return shade;
}

// The reflected ray can reach the crown while the lip hides the column.
fn reflected_plume(delta: vec3f, ray: vec3f, raised: bool) -> f32 {
    let r2 = dot(ray.xz, ray.xz);
    let b = dot(delta.xz, ray.xz);
    let along = -b / max(r2, 1e-4);
    if along <= 0. { return 0.; }
    let height = delta.y + ray.y * along;
    if height <= -.1 || height >= APEX * 1.12 { return 0.; }
    let miss = length(delta.xz + ray.xz * along);
    let width = .9 + .2 * height;
    let wall_radius = select(2.85, LIP, water.sky_tier.w > .5);
    let wall_height = select(.6, .797 + .05, water.sky_tier.w > .5);
    let c = dot(delta.xz, delta.xz) - wall_radius * wall_radius;
    let disc = b * b - r2 * c;
    var wall = 1.;
    if !raised && c > 0. && disc > 0. {
        let h = ray.y * (-b - sqrt(disc)) / max(r2, 1e-4);
        wall = smoothstep(wall_height - .1, wall_height + .15, h);
    }
    return wall * (1. - smoothstep(width * .3, width, miss)) * smoothstep(-.1, .4, height)
         * (1. - smoothstep(APEX * .85, APEX * 1.12, height));
}

// The GL host disables the planar mirror for fountains. March through
// this eye's opaque scene and fade out to its published overcast sky.
fn reflected_scene(view: vec3f, n: vec3f) -> vec3f {
    let normal = normalize((camera.view * vec4f(n, 0.)).xyz);
    let ray = reflect(normalize(view), normal);
    let sky = water.sky_tier.rgb;
    var p = view;
    var stride = .12;
    for (var i = 0u; i < 16u; i++) {
        p += ray * stride;
        stride *= 1.32;
        let clip = project(vec4f(p, 1.));
        if clip.w <= 0. { break; }
        let at = clip.xy / clip.w * vec2f(.5, -.5) + .5;
        let edge = min(at, 1. - at);
        if any(edge < vec2f(0.)) { break; }
        let gap = -p.z - surface(at);
        if gap > 0. && gap < stride * 2. + .25 {
            let weight = smoothstep(0., .08, min(edge.x, edge.y)) * (1. - f32(i) / 16.);
            return mix(sky, textureSampleLevel(scene, clamped, at, 0.).rgb, weight);
        }
    }
    return sky;
}

fn pool_floor(p: vec2f, uv: vec2f, depth: f32, slope: vec2f, churn: f32, shade: f32) -> vec3f {
    let time = water.clocks.y;
    let offset = slope * vec2f(.035, -.035);
    let bottom = surface(clamp(uv + offset, vec2f(.001), vec2f(.999)));
    let at = select(uv + offset, uv, bottom < depth);
    let thickness = clamp(surface(at) - depth, 0., 2.);
    var color = textureSampleLevel(scene, clamped, at, 0.).rgb;
    let dapple = smoothstep(.55, .85, noise2(p * 7. + time * vec2f(2.3, -3.1)))
               * smoothstep(.4, .8, noise2(p * 3.1 - time * vec2f(1.7, .9)));
    let focused = caustic(p * 2.2 + slope * 3., time * .6);
    color *= 1. + focused * 1.4 * exp(-thickness * 1.2) * (1. - .6 * churn)
                * clamp(-water.sun.y * 1.5, 0., 1.) * (1. - shade);
    color *= 1. - .4 * shade + .5 * shade * dapple;
    color = mix(color, vec3f(.13, .29, .30), .3 + .55 * (1. - exp(-thickness * .7)));
    return mix(color, vec3f(.55, .72, .74), churn * .45);
}

@fragment
fn basin(v: Pool) -> @location(0) vec4f {
    let p = v.world.xz;
    let time = water.clocks.y;
    var slope = vec2f(cos(p.x * 2.3 + time * 1.7), sin(p.y * 2.8 - time * 1.4)) * .02;
    slope += vec2f(cos(p.y * 7.1 + time * 3.), sin(p.x * 6.7 - time * 2.5)) * .01;
    var foam = 0.;
    var churn = 0.;
    var plume = 0.;
    var shade = 0.;
    let eye = eye_ray(v.world);
    for (var i = 0u; i < 5u; i++) {
        let delta = v.world - water.basins[i].xyz;
        let d = length(delta.xz);
        if d >= 7. || water.basins[i].w <= 0. { continue; }
        let step_angle = TAU / SIDES;
        let angle = atan2(delta.z, select(delta.x, .00001, d < .00001));
        let polygon = d * cos((fract(angle / step_angle) - .5) * step_angle) / cos(.5 * step_angle);
        let raised = water.sky_tier.w > .5 && delta.y > .4;
        let low = water.sky_tier.w > .5 && !raised;
        if low && polygon < LIP { discard; }
        let detail = pool_surface(p, delta.xz / max(d, .01), d, polygon, angle, low);
        slope += detail.slope;
        foam += detail.foam;
        churn = detail.churn;
        shade += plume_shadow(delta.xz);
        let ray = reflect(-eye, normalize(horizontal(-slope * .6, 1.)));
        plume = max(plume, reflected_plume(delta, ray, raised));
    }
    for (var i = 0u; i < 8u; i++) {
        let wake = water.wakes[i];
        let age = time - wake.w;
        if age >= 0. && age < 2.5 && abs(wake.y - v.world.y) < 2. {
            let delta = p - wake.xz;
            let d = length(delta);
            let band = d - age * 2.5;
            let ring = exp(-band * band * 5.) * exp(-age * 1.4) * water.motion[i].w;
            slope += delta / max(d, .01) * cos(band * 11.) * ring * .20;
            foam += ring * .2;
        }
    }
    let normal = normalize(horizontal(-slope, 1.));
    let fresnel = .15 + .72 * pow(1. - clamp(dot(normal, eye), 0., 1.), 3.);
    let view = (camera.view * vec4f(v.world, 1.)).xyz;
    shade = clamp(shade, 0., .8);
    let floor_light = pool_floor(p, screen_uv(v.position.xy), -view.z, slope, churn, shade);
    let sky = min(water.sky_tier.rgb * .55 + water.sunlight.rgb * .55, vec3f(1.));
    let mirror = mix(reflected_scene(view, normal), sky, plume * .85);
    let halfway = normal_or(eye - water.sun.xyz, normal);
    let glint = pow(max(0., dot(normal, halfway)), 180.) * .65 * (1. - shade);
    let color = mix(floor_light, mirror, fresnel) + glint * water.sunlight.rgb;
    return vec4f(mix(color, vec3f(.88, .94, .96), clamp(foam, 0., .85)), 1.);
}
