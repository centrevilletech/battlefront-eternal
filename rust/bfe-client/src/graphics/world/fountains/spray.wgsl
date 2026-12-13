// Fine spray is accumulated into a cleared half-size layer. The two
// halves of the fountain reuse it on opposite sides of the column draw.
@fragment
fn mist(v: Billboard) -> @location(0) vec4f {
    let q = v.uv * 2. - 1.;
    let r2 = dot(q, q);
    let t = textureSampleBias(atlas, clamped, v.cell.xy + v.uv * v.cell.zw, 3.);
    if r2 > 1. { discard; }
    let height = smoothstep(v.level - .05, v.level + .3, v.world.y);
    var alpha = v.look.x * height * exp(-3. * r2) * (.35 + .9 * t.a);
    if alpha < .002 { discard; }
    let uv = v.position.xy / ceil(camera.fade_resolution.zw * .5);
    alpha *= softly(uv, v.depth, .8);
    return vec4f(v.tint * (.85 + .1 * t.b) * alpha, alpha);
}

@vertex
fn screen(@builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((id << 1u) & 2u), f32(id & 2u));
    return vec4f(p * 2. - 1., 0., 1.);
}

@fragment
fn composite(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    // In this pass the scene slot holds the completed spray layer.
    let uv = screen_uv(pixel.xy);
    if textureSampleLevel(scene, clamped, uv, 0.).a < .002 { discard; }
    let size = vec2f(textureDimensions(scene));
    let p = uv * size - .5;
    let base = floor(p);
    let f = fract(p);
    let depth = surface(uv);
    var total = 0.;
    var color = vec4f(0.);
    for (var i = 0u; i < 4u; i++) {
        let offset = vec2f(f32(i & 1u), f32(i >> 1u));
        let at = (base + offset + .5) / size;
        let bilinear = mix(1. - f, f, offset);
        let continuity = exp(-abs(depth - surface(at)) * 4. / max(1., depth * .02));
        // If all four neighbors are behind a thin foreground feature,
        // do not normalize their tiny weights back into visible spray.
        if continuity < 1e-4 { continue; }
        let weight = bilinear.x * bilinear.y * continuity + 1e-4;
        color += textureSampleLevel(scene, clamped, at, 0.) * weight;
        total += weight;
    }
    if total < 1e-4 { discard; }
    color /= total;
    return vec4f(min(color.rgb, vec3f(1.)), color.a * .3);
}

struct Splash {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) alpha: f32,
    @location(2) depth: f32,
}

@vertex
fn splash_vertex(@location(0) seed: vec4f, @builtin(vertex_index) id: u32) -> Splash {
    let i = u32(seed.x);
    let wake = water.spray_wakes[i];
    var origin = wake.xyz + vec3f(0., .15, 0.);
    let age = water.clocks.z - wake.w;
    let life = .7;
    var wet = false;
    for (var j = 0u; j < 5u; j++) {
        let source = water.spray_sources[j];
        let d = distance(origin.xz, source.xz);
        if source.w > .5 && d < 6.3 && abs(origin.y - source.y) < 1.8 {
            wet = true;
            origin.y = source.y + select(-.25, .58, d < 3.9);
        }
    }
    if !wet || age <= 0. || age >= life {
        var hidden: Splash;
        hidden.position = vec4f(2., 2., 2., 1.);
        return hidden;
    }
    let speed = (.7 + seed.w * 2.) * water.spray_motion[i].w;
    let velocity = horizontal(direction(seed.y * TAU) * speed, 2. + seed.z * 2.);
    let world = origin + velocity * age + vec3f(0., -7.5 * age * age, 0.);
    let size = .028 + seed.w * .035;
    let uv = vec2f(f32(id >> 1u), 1. - f32(id & 1u));
    let shift = (uv - .5) * vec2f(size, size * (1. + abs(velocity.y - 15. * age) * .12));
    let view = camera.view * vec4f(world, 1.) + vec4f(shift, 0., 0.);
    let alpha = smoothstep(0., .10, age) * (1. - smoothstep(life * .8, life, age));
    return Splash(project(view), uv, alpha, -view.z);
}

@fragment
fn splash(v: Splash) -> @location(0) vec4f {
    let p = v.uv * 2. - 1.;
    let r2 = dot(p, p);
    if r2 > 1. { discard; }
    let alpha = v.alpha * (1. - smoothstep(.3, 1., r2)) * .55;
    let light = pow(max(0., 1. - length(p - vec2f(-.3, .4))), 5.);
    let color = mix(vec3f(.66, .81, .86), vec3f(.95, 1., 1.), light);
    return vec4f(color, alpha * smoothstep(0., .12, surface(screen_uv(v.position.xy)) - v.depth));
}
