// The Enhanced light streaks have no sprite texture. Expand their two
// published endpoints in each eye, then shade the visible capsule.
struct Streak {
    @builtin(position) position: vec4f,
    @location(0) plane: vec2f,
    @location(1) head: vec3f,
    @location(2) tail: vec3f,
    @location(3) color: vec4f,
    @location(4) size: vec4f,
    @location(5) energy: vec2f,
}

@vertex
fn streak(sprite: Sprite, @builtin(vertex_index) id: u32) -> Streak {
    let corner = corner_at(id);
    var h = (camera.view * vec4f(sprite.position, 1.)).xyz;
    var t = (camera.view * vec4f(sprite.axis, 1.)).xyz;
    const near = .06;
    var result: Streak;
    if h.z > -near && t.z > -near {
        result.position = vec4f(2., 2., 2., 1.);
        return result;
    }
    if h.z > -near { h = mix(t, h, (t.z + near) / (t.z - h.z)); }
    if t.z > -near { t = mix(h, t, (h.z + near) / (h.z - t.z)); }
    let depth = min(-h.z, -t.z);
    let pixel = 2. * depth / max(abs(camera.projection[1].y) * camera.fade_resolution.w, 1.);
    let glow = max(sprite.shape.y, pixel * 2.5);
    let core = max(sprite.shape.x, pixel * .75);
    let hp = h.xy / -h.z;
    let tp = t.xy / -t.z;
    let radii = 3.2 * glow / vec2f(-h.z, -t.z);
    let d = length(tp-hp);
    let dir = select(vec2f(1., 0.), (tp-hp) / max(d, 1e-7), d > 1e-7);
    let across = vec2f(-dir.y, dir.x);
    let p = mix(hp - dir*radii.x, tp + dir*radii.y, corner.x * .5 + .5)
          + across * max(radii.x, radii.y) * corner.y;
    var clip = camera.projection * vec4f(p * depth, -depth, 1.);
    clip += vec4f(camera.sample_offset.xy * clip.w, 0., 0.);
    clip.z = .5 * (clip.z + clip.w);
    let energy = clamp(sprite.shape.xy / vec2f(core, glow), vec2f(0., .08), vec2f(1.));
    return Streak(clip, p, h, t, sprite.color, vec4f(core, glow, sprite.shape.zw), energy);
}

struct Light {
    @location(0) color: vec4f,
    @builtin(frag_depth) depth: f32,
}

@fragment
fn radiance(v: Streak) -> Light {
    let ray = normalize(vec3f(v.plane, -1.));
    let span = v.tail - v.head;
    let rv = dot(ray, span);
    let vv = dot(span, span);
    let den = vv - rv * rv;
    var s = 0.;
    if den > 1e-6 { s = clamp((rv * dot(ray, v.head) - dot(span, v.head)) / den, 0., 1.); }
    let closest = v.head + span * s;
    let along = dot(ray, closest);
    if along <= 0. { discard; }
    let d2 = max(dot(closest, closest) - along * along, 0.);
    let d = sqrt(d2);
    let core = v.size.x * mix(1., v.size.w, s);
    let glow = v.size.y * mix(1., .7, s);
    let axial = select(1., abs(rv) * inverseSqrt(max(vv, 1e-8)), vv > 1e-8);
    let hot = (1. - smoothstep(core * .5, core * 1.15, d)) * v.energy.x;
    let sheath = exp(-d2 / (glow * glow) * 2.6) * (1. + .5 * axial);
    let halo = exp(-d / glow * 2.2) * .3;
    let flicker = .93 + .07 * sin(camera.eye_time.w * 97. + v.size.z * 40.);
    let energy = mix(v.color.rgb, vec3f(1.), .75) * hot * 2. + v.color.rgb * (sheath * 1.6 + halo);
    let body = mix(1., .3, s * s);
    let point = ray * along;
    let range = camera.fade_resolution.xy;
    let fade = clamp((range.y + point.z) / max(range.y - range.x, 1.), 0., 1.);
    let soft = intersection_alpha(v.position.xy, -point.z, max(glow * .8, .05));
    let color = (1. - exp(-energy * v.color.a * body * flicker * v.energy.y)) * fade * fade * soft;
    let peak = max(color.r, max(color.g, color.b));
    if peak < .002 { discard; }
    let clip = camera.projection * vec4f(point, 1.);
    return Light(vec4f(color, peak * .55), clamp(.5 * (clip.z / clip.w + 1.), 0., 1.));
}
