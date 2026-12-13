// Port of bfe-render/shaders/post-hud/look-finish.frag. Shader Patch and
// AMD FidelityFX CAS (MIT), copyright (c) 2018 Hayden Kearns and (c) 2017-2019
// Advanced Micro Devices, Inc. See that directory's NOTICE.
// Contrast adaptive sharpening works in linear light and reads black
// outside the frame. These are the preset's reciprocal and root estimates.
fn cas_texel(p: vec2i, size: vec2i) -> vec3f {
    if any(p < vec2i(0)) || any(p >= size) {
        return vec3f(0.);
    }
    return to_linear(textureLoad(source, p, 0).rgb);
}

fn cas(p: vec2i, size: vec2i) -> vec3f {
    let b = cas_texel(p + vec2i(0, 1), size);
    let d = cas_texel(p - vec2i(1, 0), size);
    let e = cas_texel(p, size);
    let f = cas_texel(p + vec2i(1, 0), size);
    let h = cas_texel(p - vec2i(0, 1), size);
    let low = min(min(min(d.g, e.g), f.g), min(b.g, h.g));
    let high = max(max(max(d.g, e.g), f.g), max(b.g, h.g));
    let rcp = bitcast<f32>(0x7ef07ebbu - bitcast<u32>(high));
    let room = saturate(min(low, 1. - high) * rcp);
    let root = bitcast<f32>((bitcast<u32>(room) >> 1u) + 0x1fbc4639u);
    let w = root * params.x;
    let a = 1. + 4. * w;
    let approx = bitcast<f32>(0x7ef19fffu - bitcast<u32>(a));
    let weight = approx * (-approx * a + 2.);
    return saturate((b * w + d * w + f * w + h * w + e) * weight);
}

// With no authored CAS the temporal path instead sharpens the encoded
// resolved values. Clamping to the edge is intentional for this filter.
fn temporal_sharpen(p: vec2i, size: vec2i) -> vec3f {
    let last = size - vec2i(1);
    let b = textureLoad(source, min(p + vec2i(0, 1), last), 0).rgb;
    let d = textureLoad(source, max(p - vec2i(1, 0), vec2i(0)), 0).rgb;
    let e = textureLoad(source, p, 0).rgb;
    let f = textureLoad(source, min(p + vec2i(1, 0), last), 0).rgb;
    let h = textureLoad(source, max(p - vec2i(0, 1), vec2i(0)), 0).rgb;
    let low = min(e, min(min(b, d), min(f, h)));
    let high = max(e, max(max(b, d), max(f, h)));
    let amount = sqrt(saturate(min(low, 2. - high) / max(high, vec3f(1e-4))));
    let w = -amount / mix(8., 5., params.y);
    return saturate((e + (b + d + f + h) * w) / (1. + 4. * w));
}

@fragment
fn look_finish(v: Interpolated) -> @location(0) vec4f {
    let p = vec2i(v.position.xy);
    let size = vec2i(textureDimensions(source));
    var c: vec3f;
    if params.x < 0. {
        // The preset stores the sharpened result as an 8-bit sRGB image.
        c = to_linear(floor(to_srgb(cas(p, size)) * 255. + .5) / 255.);
    } else if params.y >= 0. {
        c = to_linear(temporal_sharpen(p, size));
    } else {
        c = to_linear(textureLoad(source, p, 0).rgb);
    }
    if params.z != params.w {
        let t = saturate((distance(v.uv, vec2f(.5)) - params.w) / (params.z - params.w));
        c *= t * t * (3. - 2. * t);
    }
    // GL's gl_FragCoord has a bottom-left origin. Match its fixed dither
    // in display pixels so it never moves with jitter or an eye's pose.
    let pixel = vec2f(vec2i(p.x, size.y - 1 - p.y));
    let n = fract(52.9829189 * fract(dot(pixel, vec2f(.06711056, .00583715)))) * 2. - 1.;
    let dither = sign(n) * (1. - sqrt(1. - abs(n))) / 255.;
    return vec4f(to_srgb(c) + dither, 1.);
}
