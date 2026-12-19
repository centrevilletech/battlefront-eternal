// Analytic caster planes, in shadow texels. Layers zero and one have
// opposite depth tests at .5. The moving-only layers reverse those tests.
struct Probe {
    @builtin(position) point: vec4f,
    @location(0) @interpolate(flat) cell: u32,
}

@vertex
fn fullscreen(@builtin(vertex_index) index: u32, @builtin(instance_index) cell: u32) -> Probe {
    let xy = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return Probe(vec4f(2. * xy - 1., 0., 1.), cell);
}

fn slope_at(cell: u32) -> vec2f {
    if cell == 0u { return vec2f(.00025, -.00033); }
    if cell == 1u { return vec2f(.000014, .000009); }
    if cell == 2u { return vec2f(.0025, .0004); }
    return vec2f(0.);
}

fn plane_z(cell: u32, xy: vec2f) -> f32 {
    let base = select(.4, .6, cell == 1u || cell == 4u);
    return base + dot(slope_at(cell), xy - 32.);
}

@fragment
fn fill(v: Probe) -> @builtin(frag_depth) f32 {
    return plane_z(v.cell, v.point.xy);
}

@fragment
fn sample_planes(v: Probe) -> @location(0) vec4f {
    let row = u32(v.point.y);
    let x = floor(v.point.x);
    if row < 3u {
        // Traverse a texel along both axes, checking contact, a receiver
        // 30 mm behind the plane, and one inside the 15 mm bias.
        let xy = 31.5 + fract(vec2f(x, 7. * x) / 64.);
        let p = vec3f((xy / 64. - .5) * vec2f(2., -2.), plane_z(row, xy));
        let facet = vec3f(-slope_at(row) * 64., 1.);
        return vec4f(cascade_sample(row, p, facet, false),
                     cascade_sample(row, p + vec3f(0., 0., .03 / 2999.), facet, false),
                     cascade_sample(row, p + vec3f(0., 0., .01 / 2999.), facet, false), 1.);
    }
    // Each split spans 20 pixels. The last two are its overlap.
    let p = vec3f((x + (f32(row) - 3.) * 64.) * .01, -.25, .5);
    return vec4f(visibility_at(p, vec3f(0., 0., 1.), false),
                 visibility_at(p, vec3f(0.), true), 0., 1.);
}
