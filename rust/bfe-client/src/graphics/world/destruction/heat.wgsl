// The motion pass already supplies current and previous world positions.
// On actors, the four matrix attributes instead hold three inverse rows
// and the heat, heat base, heat scale and soot of a piece.
@vertex
fn actor(v: Geometry, @location(10) previous: vec3f,
         @location(11) tear: vec4f, @location(12) dissolve: f32) -> Interpolated {
    let mesh = Geometry(v.position, v.normal, v.uv, v.color, v.weights0, v.weights1,
                        vec4f(1., 0., 0., 0.), vec4f(0., 1., 0., 0.),
                        vec4f(0., 0., 1., 0.), vec4f(0., 0., 0., 1.));
    var result = project(mesh, previous, 1u);
    // Arms and their attachments use the screen-locked motion mask.
    // A camera turn must not drag a world-space history across them.
    if camera.sample_offset.w < 0. { result.previous = result.current; }
    if dissolve >= 0. {
        let p = vec4f(v.position, 1.);
        result.piece = vec4f(dot(v.x, p), dot(v.y, p), dot(v.z, p), dissolve);
        result.heat = v.translation;
        result.tear = tear;
    }
    return result;
}

// The same local 3D noise picks out both luminous patches and the ragged
// edges of a crumbling piece. It must remain stable between eyes and poses.
fn piece_hash(p: vec3f) -> f32 {
    let h = fract(p * .3183099 + .1) * 17.;
    return fract(h.x * h.y * h.z * (h.x + h.y + h.z));
}

fn piece_noise(p: vec3f) -> f32 {
    let i = floor(p);
    let f = smoothstep(vec3f(0.), vec3f(1.), fract(p));
    let a = mix(piece_hash(i), piece_hash(i + vec3f(1., 0., 0.)), f.x);
    let b = mix(piece_hash(i + vec3f(0., 1., 0.)), piece_hash(i + vec3f(1., 1., 0.)), f.x);
    let c = mix(piece_hash(i + vec3f(0., 0., 1.)), piece_hash(i + vec3f(1., 0., 1.)), f.x);
    let d = mix(piece_hash(i + vec3f(0., 1., 1.)), piece_hash(i + 1.), f.x);
    return mix(mix(a, b, f.y), mix(c, d, f.y), f.z);
}

// Only the actor entry point receives piece data. A runtime test of
// the interpolated value alone keeps discard in opaque terrain shaders
// and can prevent hidden-surface removal before fragment shading.
override actor_heat: bool = false;
fn heated(v: Interpolated, color: vec3f) -> vec3f {
    if !actor_heat { return color; }
    if v.piece.w < 0. { return color; }
    let p = v.piece.xyz;
    let n = piece_noise(p * 13. * v.heat.z) * .62 + piece_noise(p * 34. * v.heat.z + 5.) * .38;
    if n < v.piece.w { discard; }
    let tear = max(exp(-distance(p, v.tear.xyz) / max(v.tear.w, .01)), v.heat.y);
    let scorch = clamp(tear * 1.25 + (n - .45) * .9, 0., 1.);
    let dark = color * (1. - v.heat.w * (.18 + .55 * scorch));
    let glow = smoothstep(.52, .92, tear * .8 + n * .55) * v.heat.x;
    let hot = mix(vec3f(.7, .07, .01), vec3f(1.9, .7, .16), smoothstep(.2, .7, v.heat.x));
    let white = smoothstep(.75, 1., v.heat.x) * smoothstep(.55, .9, glow);
    return dark + mix(hot, vec3f(2.4, 1.85, 1.15), white) * glow;
}
