// Plane coverage, including triangles crossing the eye, follows the
// water-refraction, water-reflection and water-textured materials.
struct Look {
    tint: vec4f,
    tile_velocity: vec4f,
    mask_tile_velocity: vec4f,
    reflection: vec4f,
    rates: vec4f,
    available: vec4f,
}

@group(1) @binding(0) var<uniform> look: Look;
@group(1) @binding(2) var main_map: texture_2d<f32>;
// The textured material uses the mask pair. Other materials bind normals.
@group(1) @binding(3) var image_a: texture_2d<f32>;
@group(1) @binding(4) var image_b: texture_2d<f32>;
@group(2) @binding(0) var bump_a: texture_2d<f32>;
@group(2) @binding(1) var bump_b: texture_2d<f32>;
@group(3) @binding(0) var<uniform> water: WaterDraw;
@group(3) @binding(1) var screen_sampler: sampler;
@group(3) @binding(2) var depth: texture_depth_2d;
@group(3) @binding(3) var scene: texture_2d<f32>;
@group(3) @binding(4) var mirror_map: texture_2d<f32>;
@group(3) @binding(5) var tiled: sampler;

struct Varying {
    @builtin(position) position: vec4f,
    @location(0) world: vec3f,
    @location(1) uv: vec2f,
    @location(2) current: vec4f,
    @location(3) previous: vec4f,
}

struct Pixel {
    @location(0) color: vec4f,
    @location(1) velocity: vec2f,
    @builtin(frag_depth) depth: f32,
}

fn surface_time() -> f32 {
    return select(camera.eye_time.w, water.clocks.x, water.flags.w > .5);
}

fn phase() -> vec3f {
    return select(fract(look.rates.xyz * camera.eye_time.w), water.phase.xyz, water.flags.w > .5);
}

@vertex
fn vertex(@location(0) p: vec3f, @location(1) uv: vec2f) -> Varying {
    var waves = water.clocks.yz;
    if water.flags.w < .5 {
        waves = .06 * look.reflection.w * sin(1.88495559 * vec2f(camera.eye_time.w, camera.previous_eye.w));
    }
    let world = p + vec3f(0., waves.x, 0.);
    let old = p + vec3f(0., waves.y, 0.);
    let current = camera.projection * camera.view * vec4f(world, 1.);
    let previous = camera.previous_projection * camera.previous_view * vec4f(old, 1.);
    // Depth gets restored per fragment. Keep plane triangles crossing the
    // near clip distance and those extending to the authored FarSceneRange.
    let clip = vec4f(current.xy + camera.sample_offset.xy * current.w, .5 * current.w, current.w);
    return Varying(clip, world, uv, current, previous);
}

fn reach(p: vec2f, limit: f32) -> f32 {
    let g = water.ground;
    if g.w > 0. && limit > g.w {
        return mix(limit, g.w, smoothstep(g.z, g.z + 80., distance(p, g.xy)));
    }
    return limit;
}

fn surface(v: Varying, color: vec4f) -> Pixel {
    let z = v.current.w;
    var lens = water.span.xy;
    if camera.effects.y > .5 {
        if z < reach(v.world.xz, water.span.z) || z > water.span.w { discard; }
        // WaterHost publishes [2, authored far] for the distant material.
        // Neither FarSceneRange nor the extended scenery projection sets its depth.
        lens = vec2f(2., water.scattering_far.w);
    } else if water.flags.w > .5 && z > reach(v.world.xz, water.span.y) {
        discard;
    } else if water.flags.w < .5 && v.current.z > z {
        discard;
    }
    let now = v.current.xy / max(z, 1e-6);
    let then = v.previous.xy / max(v.previous.w, 1e-6);
    let velocity = select(vec2f(0.), (now - then) * vec2f(.5, -.5), v.previous.w > 0.);
    var stored = .5 * v.current.z / max(z, 1e-6) + .5;
    if water.flags.w > .5 && lens.y > lens.x && lens.x > 0. {
        stored = (lens.y - lens.x * lens.y / max(z, .0001)) / (lens.y - lens.x);
    }
    return Pixel(color, velocity, clamp(stored, 0., 1.));
}

// The 2004 near scene has no fog. The 2005 one has the far scene's.
fn surface_fog(z: f32) -> f32 {
    if camera.effects.y < .5 && water.flags.w < 1.5 { return 0.; }
    let band = camera.fog_range_lights.xy;
    if band.y <= band.x { return 0.; }
    return clamp((z - band.x) / (band.y - band.x), 0., 1.);
}

fn unit(v: vec3f) -> vec3f {
    return v * inverseSqrt(max(dot(v, v), 1e-12));
}

// Refraction and High screen-space reflections use the same main camera
// range as the underwater pass. Unpublished maps have only the projection.
fn view_depth(uv: vec2f) -> f32 {
    let size = vec2i(textureDimensions(depth));
    let pixel = clamp(vec2i(uv * vec2f(size)), vec2i(0), size - 1);
    let stored = textureLoad(depth, pixel, 0);
    if water.flags.w > .5 && water.span.y > water.span.x && water.span.x > 0. {
        return water_view_depth(stored, water.span.xy);
    }
    let z = stored * 2. - 1.;
    let p = camera.projection;
    return (z * p[3].w - p[3].z) / max(z * p[2].w - p[2].z, 1e-7);
}

fn opaque(uv: vec2f) -> vec3f {
    return textureSampleLevel(scene, screen_sampler, uv, 0.).rgb;
}

// High only. The jitter belongs to the main scene copy. The bump offset
// belongs to the planar image and must not move a ray's depth comparison.
fn screen_reflection(pos: vec3f, normal: vec3f, fallback: vec3f) -> vec3f {
    let n = unit((camera.view * vec4f(normal, 0.)).xyz);
    let ray = reflect(unit(pos), n);
    var p = pos;
    var stride = .2;
    for (var i = 0; i < 24; i++) {
        p += ray * stride;
        stride *= 1.28;
        let clip = camera.projection * vec4f(p, 1.);
        if clip.w <= 0. { break; }
        let uv = (clip.xy / clip.w + camera.sample_offset.xy) * vec2f(.5, -.5) + .5;
        if any(uv < vec2f(0.)) || any(uv > vec2f(1.)) { break; }
        let gap = -p.z - view_depth(uv);
        if gap > 0. && gap < stride * 1.6 + .25 {
            let edge = min(uv, 1. - uv);
            let weight = smoothstep(0., .06, min(edge.x, edge.y)) * (1. - smoothstep(14., 24., f32(i)));
            return mix(fallback, opaque(uv), weight);
        }
    }
    return fallback;
}

// XY is the radial slope, Z is the brightness envelope at a wader's legs.
fn wake(at: vec2f, t: f32) -> vec3f {
    var out = vec3f(0.);
    if water.distortion.w == 0. { return out; }
    for (var i = 0u; i < 8u; i++) {
        let contact = water.waders[i];
        if contact.w <= 0. { continue; }
        let delta = at - contact.xy;
        let d = length(delta);
        let near_leg = (1. - smoothstep(.35, .8, d)) * contact.w;
        let wave = cos(d * 26. - t * 7.5) * exp(-max(d - .25, 0.) * 2.2) * smoothstep(.15, .3, d);
        out = vec3f(out.xy + delta / max(d, .01) * wave * .09 * contact.w, max(out.z, near_leg));
    }
    return out;
}

fn refract_color(at: vec2f, world: vec2f, z: f32, thickness: f32, ripple: vec3f) -> vec3f {
    let t = surface_time();
    let bend = vec2f(sin(world.y * 1.2 + t), -cos(world.x * .9 - t * .8));
    let bent = clamp(at + bend * .003 * min(thickness, 1.), vec2f(.001), vec2f(.999));
    let uv = select(at, bent, view_depth(bent) >= z);
    let transmission = exp(-thickness * vec3f(.22, .085, .13));
    var color = mix(look.tint.rgb * vec3f(.16, .36, .34), opaque(uv), transmission);
    let caustic = pow(max(0., sin(world.x * 2.5 + t) * sin(world.y * 2.8 - t * .8)), 8.);
    color += vec3f(.045, .07, .055) * caustic * exp(-thickness * .65);
    let edge = (1. - smoothstep(.02, .55, thickness)) * smoothstep(0., .04, thickness);
    let foam = edge * (.3 + .15 * sin(world.x * 13. + world.y * 11. + t * 1.7));
    color = mix(color, vec3f(.55, .64, .59), foam);
    let churn = .55 + .45 * sin(world.x * 37. + t * 4.1) * sin(world.y * 31. - t * 3.3);
    let hug = ripple.z * (1. - smoothstep(.015, .14, thickness)) * smoothstep(0., .01, thickness);
    let crest = clamp(length(ripple.xy) * 4., 0., 1.) * ripple.z;
    return mix(color, vec3f(.86, .92, .9), clamp(hug * churn * 1.1 + crest * .18, 0., .9));
}

// Both missing normal frames use the renderer's neutral [128,128,255].
fn normal_sample(map: texture_2d<f32>, uv: vec2f) -> vec3f {
    if look.available.x < .5 { return vec3f(1. / 255., 1. / 255., 1.); }
    return textureSampleBias(map, tiled, uv, camera.sample_offset.z).rgb * 2. - 1.;
}

fn normal_map(uv: vec2f) -> vec3f {
    return unit(mix(normal_sample(image_a, uv), normal_sample(image_b, uv), phase().x)).xzy;
}

fn waves(uv: vec2f, world: vec2f, ripple: vec2f) -> vec3f {
    let t = surface_time();
    let n = normal_map(uv);
    let flow = world * .22;
    let detail = normal_sample(image_a, flow + vec2f(.018, -.011) * t).rg;
    let crossed = normal_sample(image_b, flow * 2.17 + vec2f(-.013, .019) * t).rg;
    let slope = vec2f(cos(dot(world, vec2f(.72, .38)) + t * .95),
                      cos(dot(world, vec2f(-.31, 1.13)) - t * 1.3)) * .075;
    return normalize(vec3f(n.xz * .35 + detail * .22 + crossed * .09 + slope + ripple, 1.)).xzy;
}

fn planar(world: vec3f, uv: vec2f, fine: vec2f) -> vec3f {
    let clip = water.reflected * vec4f(world, 1.);
    var projected = clip.xy / max(.0001, clip.w) * .5 + .5 + fine;
    let d = water.distortion;
    if d.z > 0. {
        let a = textureSampleBias(bump_a, tiled, uv, camera.sample_offset.z).rg;
        let b = textureSampleBias(bump_b, tiled, uv, camera.sample_offset.z).rg;
        let delta = (mix(a, b, phase().y) * 255. - 128.) / 127.;
        projected += d.z * vec2f(d.x * delta.x - d.y * delta.y, d.y * delta.x + d.x * delta.y);
    }
    let at = clamp(vec2f(projected.x, 1. - projected.y), vec2f(.002), vec2f(.998));
    return textureSampleLevel(mirror_map, screen_sampler, at, 0.).rgb;
}

@fragment
fn textured(v: Varying) -> Pixel {
    let time = surface_time();
    let flow = look.tile_velocity;
    let mask = look.mask_tile_velocity;
    let uv = (v.uv + fract(mask.zw * time)) * mask.xy;
    let a = textureSampleBias(image_a, tiled, uv, camera.sample_offset.z).rgb;
    let b = textureSampleBias(image_b, tiled, uv, camera.sample_offset.z).rgb;
    let gloss = mix(a, b, phase().z) * look.available.z;
    let base = textureSampleBias(main_map, tiled, (v.uv + fract(flow.zw * time)) * flow.xy, camera.sample_offset.z) * look.tint;
    let h = unit(unit(camera.eye_time.xyz - v.world) - unit(camera.sun.xyz));
    let color = base.rgb + gloss * pow(max(h.y, 0.), 32.);
    return surface(v, vec4f(mix(color, camera.fog.rgb, surface_fog(v.current.w)), base.a));
}

// Low without a MainTexture multiplies the current framebuffer. The
// independent mirror is alpha blended over that tint when eligible.
@fragment
fn multiply_tint(v: Varying) -> Pixel {
    return surface(v, vec4f(mix(look.tint.rgb, vec3f(1.), surface_fog(v.current.w)), 1.));
}

@fragment
fn low_reflection(v: Varying) -> Pixel {
    let uv = v.uv * look.tile_velocity.xy;
    let n = normal_map(uv);
    let eye = unit(camera.eye_time.xyz - v.world);
    let h = unit(eye - unit(camera.sun.xyz));
    let spec = pow(clamp(dot(n, h), 0., 1.), 8.);
    let grazing = 1. - clamp(dot(n, eye), 0., 1.);
    let fresnel = mix(look.reflection.x, look.reflection.y, grazing * grazing);
    let color = planar(v.world, uv, vec2f(0.)) * look.reflection.z + vec3f(spec);
    return surface(v, vec4f(mix(color, camera.fog.rgb, surface_fog(v.current.w)), fresnel));
}

@fragment
fn enhanced(v: Varying) -> Pixel {
    let far = camera.effects.y > .5;
    let z = v.current.w;
    let at = v.position.xy / vec2f(textureDimensions(scene));
    let ripple = wake(v.world.xz, surface_time());
    var color = look.tint.rgb * vec3f(.16, .36, .34);
    var meet = 1.;
    if !far {
        let thickness = max(0., view_depth(at) - z);
        meet = smoothstep(0., .18, thickness);
        if water.flags.z > .5 || (water.flags.w < .5 && camera.eye_time.y < v.world.y) {
            color = opaque(at) * mix(vec3f(1.), look.tint.rgb, .25);
        } else {
            color = refract_color(at, v.world.xz, z, thickness, ripple);
        }
    }
    if water.flags.y > .5 {
        let uv = v.uv * look.tile_velocity.xy;
        let n = waves(uv, v.world.xz, ripple.xy);
        let dx = dpdx(n);
        let dy = dpdy(n);
        let eye = unit(camera.eye_time.xyz - v.world);
        let half_dir = unit(eye - unit(camera.sun.xyz));
        let grazing = 1. - clamp(dot(n, eye), 0., 1.);
        let fresnel = mix(max(.04, look.reflection.x * .4), look.reflection.y, pow(grazing, 5.));
        let roughness = clamp((dot(dx, dx) + dot(dy, dy)) * 50., 0., 1.);
        let spec = pow(clamp(dot(n, half_dir), 0., 1.), mix(90., 14., roughness)) * .7;
        var mirror = planar(v.world, uv, n.xz * .012);
        if !far && water.flags.x == 1. {
            mirror = screen_reflection((camera.view * vec4f(v.world, 1.)).xyz, n, mirror);
        }
        let reflected = mirror * look.reflection.z + camera.sunlight.rgb * spec * meet;
        color = mix(color, reflected, clamp(fresnel * meet, 0., 1.));
    }
    return surface(v, vec4f(mix(color, camera.fog.rgb, surface_fog(z)), 1.));
}
