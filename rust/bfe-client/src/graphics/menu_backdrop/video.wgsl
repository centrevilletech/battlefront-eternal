// Match the display-space movie passes in bfe-shell/src/movie_shaders.
// RCAS follows AMD FidelityFX Super Resolution 1 (MIT, THIRD-PARTY-NOTICES).
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear: sampler;
@group(0) @binding(2) var plane_u: texture_2d<f32>;
@group(0) @binding(3) var plane_v: texture_2d<f32>;
@group(0) @binding(4) var<uniform> span: vec2f;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let uv = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4f(uv * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.), uv);
}

@fragment
fn gradient(v: Vertex) -> @location(0) vec4f {
    let r = length(v.uv - vec2f(.4, .45));
    let inner = vec3f(12., 40., 88.) / 255.;
    let middle = vec3f(6., 21., 49.) / 255.;
    let outer = vec3f(1., 4., 12.) / 255.;
    let c = select(mix(middle, outer, clamp((r - .48) / .52, 0., 1.)),
                   mix(inner, middle, r / .48), r < .48);
    return vec4f(c, 1.);
}

// Limited-range BT.601. The chroma planes can have odd dimensions.
@fragment
fn convert(v: Vertex) -> @location(0) vec4f {
    let y = (textureSample(source, linear, v.uv).r - 16. / 255.) * (255. / 219.);
    let u = (textureSample(plane_u, linear, v.uv).r - 128. / 255.) * (255. / 224.);
    let cr = (textureSample(plane_v, linear, v.uv).r - 128. / 255.) * (255. / 224.);
    let rgb = vec3f(y + 1.402 * cr, y - .344136 * u - .714136 * cr, y + 1.772 * u);
    return vec4f(saturate(rgb), 1.);
}

// Group the two centre Catmull-Rom taps into a single filtered sample.
fn row(x: vec3f, y: f32, weights: vec3f) -> vec3f {
    return textureSample(source, linear, vec2f(x.x, y)).rgb * weights.x
         + textureSample(source, linear, vec2f(x.y, y)).rgb * weights.y
         + textureSample(source, linear, vec2f(x.z, y)).rgb * weights.z;
}

@fragment
fn upscale(v: Vertex) -> @location(0) vec4f {
    let size = vec2f(textureDimensions(source));
    let coord = ((v.uv - .5) * span + .5) * size;
    let center = floor(coord - .5) + .5;
    let f = coord - center;
    let w0 = f * (-.5 + f * (1. - .5 * f));
    let w1 = 1. + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (.5 + f * (2. - 1.5 * f));
    let w3 = f * f * (-.5 + .5 * f);
    let w12 = w1 + w2;
    let a = (center - 1.) / size;
    let b = (center + w2 / w12) / size;
    let c = (center + 2.) / size;
    let x = vec3f(a.x, b.x, c.x);
    let w = vec3f(w0.x, w12.x, w3.x);
    let rgb = row(x, a.y, w) * w0.y + row(x, b.y, w) * w12.y + row(x, c.y, w) * w3.y;
    return vec4f(saturate(rgb), 1.);
}

@fragment
fn sharpen(v: Vertex) -> @location(0) vec4f {
    let p = vec2i(v.position.xy);
    let last = vec2i(textureDimensions(source)) - 1;
    let b = textureLoad(source, min(p + vec2i(0, 1), last), 0).rgb;
    let d = textureLoad(source, max(p - vec2i(1, 0), vec2i(0)), 0).rgb;
    let e = textureLoad(source, p, 0).rgb;
    let f = textureLoad(source, min(p + vec2i(1, 0), last), 0).rgb;
    let h = textureLoad(source, max(p - vec2i(0, 1), vec2i(0)), 0).rgb;
    let lo = min(min(b, d), min(min(e, f), h));
    let hi = max(max(b, d), max(max(e, f), h));
    let lobes = max(-lo / (4. * hi + 1e-5), (1. - hi) / (4. * lo - 4. - 1e-5));
    let lobe = clamp(max(lobes.r, max(lobes.g, lobes.b)), -.1875, 0.) * exp2(-.6);
    let rgb = (lobe * (b + d + f + h) + e) / (4. * lobe + 1.);
    return vec4f(saturate(rgb), 1.);
}

// Same thirteen samples per direction as PageBlur. Filter alpha along with
// premultiplied RGB so a translucent Slint layer keeps its edge coverage.
@fragment
fn blur(v: Vertex) -> @location(0) vec4f {
    var sum = vec4f(0.);
    var weights = 0.;
    for (var i = -6; i <= 6; i++) {
        let f = f32(i) * .5;
        let w = exp(-.5 * f * f);
        sum += textureSample(source, linear, v.uv + span * f) * w;
        weights += w;
    }
    return sum / weights;
}
