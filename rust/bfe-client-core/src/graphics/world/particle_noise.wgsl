// Authored noise field for jet exhaust and rolling dust.
fn hash(p: vec2f) -> f32 {
    return fract(sin(dot(p, vec2f(127.1, 311.7))) * 43758.5453);
}

fn noise(p: vec2f) -> f32 {
    let i = floor(p);
    let f = smoothstep(vec2f(0.), vec2f(1.), fract(p));
    return mix(mix(hash(i), hash(i + vec2f(1., 0.)), f.x),
               mix(hash(i + vec2f(0., 1.)), hash(i + 1.), f.x), f.y);
}
