// The common CSM publishes the split ends in metres, a shared view-depth
// row and inverse-transpose planes in top-down texture coordinates.
struct Cascades {
    projection: array<mat4x4f, 4>,
    // Full layer count, strength, inverse texture size, unit layer count.
    settings: vec4f,
    ground_reach: vec4f,
    depth: vec4f,
    ends: vec4f,
    planes: array<mat3x3f, 4>,
}
@group(2) @binding(0) var<uniform> shadows: Cascades;
@group(2) @binding(1) var sun_depth: texture_depth_2d_array;
@group(2) @binding(2) var compare_depth: sampler_comparison;
@group(2) @binding(4) var unit_depth: texture_depth_2d_array;
@group(2) @binding(7) var shadow_taps: sampler;

// Same 15 mm toward the light as the GL shadow metadata. No extra
// slope-scaled caster offset can detach a shadow from its contact.
const shadow_bias = .015 / 2999.;

// Four bilinear comparisons integrate the nine-texel filter. Correct each
// reference on the receiving plane, including the sub-texel tap position.
fn filtered_shadow(depth: texture_depth_2d_array, layer: u32, uv: vec2f, z: f32,
                   size: f32, slope: vec2f) -> f32 {
    let pixel = uv * size - .5;
    let base = floor(pixel);
    let f = fract(pixel);
    let wa = 2. - f;
    let wb = 1. + f;
    let a = base - .5 + 1. / wa;
    let b = base + 1.5 + f / wb;
    let da = slope * (a - uv * size);
    let db = slope * (b - uv * size);
    let reference = z + clamp(vec4f(da.x, db.x, da.x, db.x) + vec4f(da.yy, db.yy),
                              vec4f(-.002), vec4f(.002));
    let lo = a / size;
    let hi = b / size;
    return (wa.x * wa.y * textureSampleCompareLevel(depth, compare_depth, lo, layer, reference.x)
          + wb.x * wa.y * textureSampleCompareLevel(depth, compare_depth, vec2f(hi.x, lo.y), layer, reference.y)
          + wa.x * wb.y * textureSampleCompareLevel(depth, compare_depth, vec2f(lo.x, hi.y), layer, reference.z)
          + wb.x * wb.y * textureSampleCompareLevel(depth, compare_depth, hi, layer, reference.w)) / 9.;
}

// On steep facets neighbouring texels need independent reference depths.
// Each gather returns bottom left, bottom right, top right, top left.
// Four gathers cover the entire GL 4x4 kernel without sixteen texture calls.
fn plane_block(layer: u32, origin: vec2f, offset: vec2f, step: vec2f,
               z: f32, wx: vec2f, wy: vec2f) -> f32 {
    let samples = textureGather(sun_depth, shadow_taps, origin, layer);
    let corner = dot(step, offset);
    let dz = corner + vec4f(step.y, step.x + step.y, step.x, 0.);
    // A grazing wall can change depth by more than six metres between
    // texels. Clipping that gradient makes the wall shadow itself. Bound
    // only the final depth, so empty texels at the far plane stay lit.
    let reference = clamp(z + dz, vec4f(0.), vec4f(1.));
    return dot(wx.xyyx * wy.yyxx, select(vec4f(0.), vec4f(1.), reference <= samples));
}

fn plane_shadow(layer: u32, uv: vec2f, z: f32, facet: vec3f) -> f32 {
    let plane = shadows.planes[layer] * facet;
    var slope = vec2f(0.);
    if abs(plane.z) > 1e-12 { slope = -plane.xy * shadows.settings.z / plane.z; }
    let size = f32(textureDimensions(sun_depth).x);
    // A bilinear footprint shares a reference. If a neighbouring texel
    // can differ by more than the bias it can shadow its own plane, even
    // on a shallow slope. Gather those taps independently as well.
    if abs(slope.x) + abs(slope.y) <= shadow_bias {
        return filtered_shadow(sun_depth, layer, uv, z, size, slope);
    }
    let pixel = uv * size - .5;
    let base = floor(pixel);
    let f = fract(pixel);
    let a = base / size;
    let b = (base + 2.) / size;
    let left = vec2f(1. - f.x, 1.);
    let right = vec2f(1., f.x);
    let top = vec2f(1. - f.y, 1.);
    let bottom = vec2f(1., f.y);
    return (plane_block(layer, a, vec2f(-1.) - f, slope, z, left, top)
          + plane_block(layer, vec2f(b.x, a.y), vec2f(1., -1.) - f, slope, z, right, top)
          + plane_block(layer, vec2f(a.x, b.y), vec2f(-1., 1.) - f, slope, z, left, bottom)
          + plane_block(layer, b, vec2f(1.) - f, slope, z, right, bottom)) / 9.;
}

fn cascade_sample(layer: u32, p: vec3f, facet: vec3f, units: bool) -> f32 {
    let clip = shadows.projection[layer] * vec4f(p, 1.);
    if any(abs(clip.xy) > vec2f(1.)) || clip.z < 0. || clip.z > 1. { return 1.; }
    let uv = clip.xy * vec2f(.5, -.5) + .5;
    let z = clip.z - shadow_bias;
    if !units { return plane_shadow(layer, uv, z, facet); }
    let size = f32(textureDimensions(unit_depth).x);
    if layer == 2u {
        // The far cell occupies the upper left quarter of its array layer.
        let edge = max(1., floor(size * .5));
        let at = clamp(uv * edge, vec2f(.5), vec2f(edge - .5)) / size;
        return textureSampleCompareLevel(unit_depth, compare_depth, at, layer, z);
    }
    return filtered_shadow(unit_depth, layer, uv, z, size, vec2f(0.));
}

fn visibility_at(p: vec3f, facet: vec3f, units: bool) -> f32 {
    let count = u32(select(shadows.settings.x, shadows.settings.w, units));
    if count == 0u || camera.effects.y > .5 { return 1.; }
    let depth = dot(shadows.depth, vec4f(p, 1.));
    var start = 0.;
    for (var i = 0u; i < count; i++) {
        let end = shadows.ends[i];
        if depth < end {
            var light = cascade_sample(i, p, facet, units);
            let blend = mix(start, end, .9);
            if depth > blend {
                let t = smoothstep(blend, end, depth);
                if i + 1u < count {
                    light = mix(light, cascade_sample(i + 1u, p, facet, units), t);
                } else {
                    light = mix(light, 1., t);
                }
            }
            return mix(1., light, shadows.settings.y);
        }
        start = end;
    }
    return 1.;
}
