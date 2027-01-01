// A lattice anchored to the world gives every patch a different portion
// of the same authored texture. Adjacent triangles agree on both endpoints
// of their common edge. Use the original gradients across wrap boundaries.
fn patch_offset(node: vec2f) -> vec2f {
    var p = fract(node.xyx * vec3f(.1031, .1030, .0973));
    p += dot(p, p.yzx + 33.33);
    return fract((p.xx + p.yz) * p.zy);
}

fn ground_sample(layer: texture_2d<f32>, uv: vec2f, dx: vec2f, dy: vec2f) -> vec4f {
    if camera.top.w < .5 {
        return textureSampleGrad(layer, repeat_sampler, uv, dx, dy);
    }
    let grid = vec2f(uv.x - uv.y * .57735027, uv.y * 1.15470054);
    let cell = floor(grid);
    let f = fract(grid);
    let third = 1. - f.x - f.y;
    let corner = select(vec2f(1.), vec2f(0.), third >= 0.);
    let edges = select(1. - f.yx, f, third >= 0.);
    let bary = vec3f(edges, abs(third));
    let weights = bary * bary * bary;
    let w = weights / dot(weights, vec3f(1.));
    // A small negative mip bias offsets the contrast lost in the blend.
    let a = textureSampleGrad(layer, repeat_sampler, uv + patch_offset(cell + vec2f(1., 0.)), dx * .85, dy * .85);
    let b = textureSampleGrad(layer, repeat_sampler, uv + patch_offset(cell + vec2f(0., 1.)), dx * .85, dy * .85);
    let c = textureSampleGrad(layer, repeat_sampler, uv + patch_offset(cell + corner), dx * .85, dy * .85);
    return a * w.x + b * w.y + c * w.z;
}

// Project the world point and both derivatives into the same tile basis.
// XY select the axes. ZW are the signed, scaled cosine and sine.
fn terrain_uv(p: vec3f, tile: vec4f) -> vec2f {
    let uv = vec2f(p[u32(tile.x)], p[u32(tile.y)]);
    return uv * tile.z + vec2f(-uv.y, uv.x) * tile.w;
}

fn paint(layer: texture_2d<f32>, weight: f32, tile: vec4f, p: vec3f, dx: vec3f, dy: vec3f) -> vec4f {
    if weight <= .002 { return vec4f(0.); }
    return weight * ground_sample(layer, terrain_uv(p, tile), terrain_uv(dx, tile), terrain_uv(dy, tile));
}

fn terrain(v: Interpolated) -> vec4f {
    let depth = v.current.w; // -view.z for both desktop and headset projections.
    let bias = exp2(camera.sample_offset.z);
    // ground_sample already breaks up repeated tiles. Let the projected
    // pixel footprint choose the mip even at long view distances.
    let dx = dpdx(v.world) * bias;
    let dy = dpdy(v.world) * bias;
    let a = v.weights0;
    let b = v.weights1;
    let count = surface.flags.w;
    var sum = paint(albedo, a.x, surface.tiles[0], v.world, dx, dy);
    if count > 1. { sum += paint(layer1, a.y, surface.tiles[1], v.world, dx, dy); }
    if count > 2. { sum += paint(layer2, a.z, surface.tiles[2], v.world, dx, dy); }
    if count > 3. { sum += paint(layer3, a.w, surface.tiles[3], v.world, dx, dy); }
    if count > 4. { sum += paint(layer4, b.x, surface.tiles[4], v.world, dx, dy); }
    if count > 5. { sum += paint(layer5, b.y, surface.tiles[5], v.world, dx, dy); }
    if count > 6. { sum += paint(layer6, b.z, surface.tiles[6], v.world, dx, dy); }
    if count > 7. { sum += paint(layer7, b.w, surface.tiles[7], v.world, dx, dy); }
    let total = dot(a + b, vec4f(1.));
    if total < .004 && surface.raster.z == 0. {
        let tile = surface.tiles[0];
        return textureSampleGrad(albedo, repeat_sampler, terrain_uv(v.world, tile), terrain_uv(dx, tile), terrain_uv(dy, tile));
    }
    let base = sum / max(total, .004);
    if surface.maps.x > 0. && depth < 80. {
        let detail = ground_sample(detail_map, v.world.xz * .5, dx.xz * .5, dy.xz * .5);
        let fade = smoothstep(30., 80., depth);
        return vec4f(base.rgb * mix(detail.rgb * 2., vec3f(1.), fade), base.a);
    }
    return base;
}

// A low-resolution overview covers ground beyond the near projection, and
// cells with no usable paint. Transition over the map's near fade interval.
fn overview_weight(v: Interpolated, horizon: bool) -> f32 {
    if surface.raster.z == 0. { return 0.; }
    if camera.effects.y > .5 || dot(v.weights0 + v.weights1, vec4f(1.)) < .004 { return 1.; }
    // The distant bank already contains the overview with fog, sky and
    // far objects. Applying an extra cross-fade here would paint it twice.
    if horizon { return 0.; }
    let fade = camera.fade_resolution.xy;
    if fade.y <= fade.x { return 0.; }
    return clamp((v.current.w - fade.x) / max(1., fade.y - fade.x), 0., 1.);
}

fn overview_color(v: Interpolated, dx: vec2f, dy: vec2f) -> vec3f {
    var value = textureSampleGrad(bump_or_overview, repeat_sampler, v.uv, dx, dy).rgb;
    var light = v.color.rgb * 2.;
    if map_lights.metadata.y > 0. {
        if camera.top.w > .5 && peak(surface.baked.rgb) > 0. {
            // The enhanced 2005 far pass matches the small map's mean to
            // the same baked ground reference used by the material compiler.
            let mean = textureSampleLevel(bump_or_overview, repeat_sampler, vec2f(.5), f32(textureNumLevels(bump_or_overview) - 1u)).rgb;
            // Some authored small maps are half as bright as their near
            // tiles. Keep the same limits as the original ground material.
            value *= clamp(surface.baked.rgb / max(mean, vec3f(.004)), vec3f(.5), vec3f(3.));
        }
        // The near ground's light without cast shadows.
        let lit = ground_light(v, normalize(v.normal));
        let total = lit.still + lit.sun;
        light = total / max(1., peak(total));
        if lit.moving { light *= min(total, vec3f(1.)); }
    } else if surface.baked.w > .5 && camera.top.w > .5 {
        let slope = dot(normalize(v.normal), -camera.sun.xyz) / max(-camera.sun.y, .25);
        light *= .5 + .5 * clamp(1. + (slope - 1.) * 2.2, 0., 1.3);
    }
    let fog = camera.fog_range_lights.xy;
    let factor = select(0., clamp((v.current.w - fog.x) / max(.0001, fog.y - fog.x), 0., 1.), fog.y > fog.x);
    return mix(value * light, camera.fog.rgb, factor);
}

// The 2005 ground's light before shadows. Its vertex colours hold every static
// light; only a light the map leaves out of them is added.
struct GroundLight { still: vec3f, sun: vec3f, moving: bool }

fn ground_light(v: Interpolated, n: vec3f) -> GroundLight {
    let flags = map_lights.terrain_light;
    let sun_dynamic = flags.x > .5;
    let back_dynamic = flags.z > .5 && map_lights.back_direction.w > .5;
    let sun = select(vec3f(0.), camera.sunlight.rgb * max(0., dot(n, -camera.sun.xyz)), sun_dynamic);
    var still = v.color.rgb;
    if back_dynamic {
        still += map_lights.back_color.rgb * max(0., dot(n, -map_lights.back_direction.xyz));
    }
    return GroundLight(still, sun, sun_dynamic || back_dynamic);
}

fn terrain_lighting(v: Interpolated, n: vec3f, texel: vec3f, facet: vec3f) -> vec3f {
    let incidence = dot(n, -camera.sun.xyz);
    if map_lights.metadata.y == 0. {
        let shadow = sunlight_at(v.world, facet);
        let baked = surface.baked.rgb;
        if surface.baked.w > .5 && camera.top.w > .5 {
            // Flat-baked terrain keeps its level-ground brightness. Slopes
            // facing away from the sun shade the snow towards sky blue.
            let slope = clamp(1. + (incidence / max(-camera.sun.y, .25) - 1.) * 2.2, 0., 1.3);
            let sun = .5 + .5 * slope * shadow;
            let light = min(v.color.rgb * max(sun, 1.), baked * sun) * 2.;
            let snow = smoothstep(.62, .85, min(texel.r, min(texel.g, texel.b)));
            return light * mix(vec3f(1.), vec3f(.9, .95, 1.05), snow * (1. - min(slope * shadow, 1.)));
        }
        return min(v.color.rgb, baked * mix(.5, 1., shadow)) * 2.;
    }

    // The 2005 diffuse pass caps each channel. Its detail pass multiplies
    // by the normalized unshadowed light only for dynamic directional lights.
    let flags = map_lights.terrain_light;
    let lit = ground_light(v, n);
    let total = lit.still + lit.sun;
    let normalized = total / max(1., peak(total));
    if !lit.moving {
        return normalized * unit_shade(v.world);
    }
    var visibility = 1.;
    if flags.y > .5 {
        if flags.x > .5 { visibility = sunlight_at(v.world, facet); }
        else { visibility = unit_visibility(v.world); }
    }
    if flags.w >= 0. {
        return min(total, vec3f(1.)) * normalized * mix(flags.w, 1., visibility);
    }
    return min(lit.still + lit.sun * visibility, vec3f(1.)) * normalized;
}

// Reconstruct the tangent frame from the posed world surface, including
// mirrored UVs. Degenerate UVs and missing maps retain the geometry normal.
