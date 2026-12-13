struct Settings {
    offset: vec2f,
    strength: f32,
    stage: u32,
}
@group(0) @binding(3) var<uniform> settings: Settings;

fn bright(uv: vec2f) -> vec3f {
    let c = min(tap(uv), vec3f(1.));
    let peak = max(c.r, max(c.g, c.b));
    let knee = clamp(peak - .65, 0., .24);
    return c * max(peak - .77, knee * knee / .48) / max(peak, .0001);
}
@fragment
fn filter_pass(v: Interpolated) -> @location(0) vec4f {
    let uv = v.uv;
    let a = settings.offset;
    let b = vec2f(-a.x, a.y);
    // Each switch is constant for the whole draw. The 2005 threshold
    // applies to the scene at half intensity, including super-white light.
    switch settings.stage {
        case 0u: {
            let c = min(tap(uv) * .5, vec3f(1.));
            let excess = dot(max(c - vec3f(settings.strength), vec3f(0.)), vec3f(.3, .59, .11));
            return vec4f(select(vec3f(0.), c, excess > .05), 1.);
        }
        case 1u: {
            let c = tap(uv+a) + tap(uv-a) + tap(uv+b) + tap(uv-b);
            return vec4f(c * settings.strength, 1.);
        }
        case 2u: {
            let c = bright(uv+a) + bright(uv-a) + bright(uv+b) + bright(uv-b);
            return vec4f(c * .25, 1.);
        }
        case 4u: { return vec4f(tap(uv), 1.); }
        default: {
            var c = tap(uv) * .227027;
            c += (tap(uv + a*1.384615) + tap(uv - a*1.384615)) * .316216;
            c += (tap(uv + a*3.230769) + tap(uv - a*3.230769)) * .070270;
            return vec4f(c, 1.);
        }
    }
}
@fragment
fn combine(v: Interpolated) -> @location(0) vec4f {
    var color = min(focused(v), vec3f(1.));
    if settings.strength > 0. {
        let amount = select(vec3f(1.), vec3f(1.) - color, settings.stage == 2u);
        color += tap(v.uv) * amount * settings.strength;
    }
    return vec4f(color, 1.);
}
