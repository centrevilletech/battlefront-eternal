// Classic uses the map material's repeating sampler and original image.
// Enhanced uses the same opaque-depth snapshot as the other soft particles.
@group(1) @binding(1) var tiled: sampler;
@group(1) @binding(2) var image: texture_2d<f32>;
@group(1) @binding(0) var opaque_depth: texture_depth_2d;

fn project(view: vec4f) -> vec4f {
    let clip = camera.projection * view;
    return vec4f(clip.xy + camera.sample_offset.xy * clip.w, (clip.z + clip.w) * .5, clip.w);
}

struct Ribbon {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
}

@vertex
fn ribbon(@location(0) p: vec3f, @location(1) uv: vec2f, @location(2) color: vec4f) -> Ribbon {
    return Ribbon(project(camera.view * vec4f(p, 1.)), uv, color);
}

@fragment
fn tint(v: Ribbon) -> @location(0) vec4f {
    return textureSampleBias(image, tiled, v.uv, camera.sample_offset.z) * v.color;
}

// Each bank publishes eye fade start/end, close range, pixel angle and
// near depth. The view instances follow the world instances in the buffer.
struct Lenses {
    world: vec4f,
    arms: vec4f,
    near_depths: vec2f,
    world_count: f32,
}
@group(2) @binding(0) var<uniform> lenses: Lenses;

struct Segment {
    @location(0) a: vec3f,
    @location(1) b: vec3f,
    @location(2) na: vec3f,
    @location(3) nb: vec3f,
    @location(4) color: vec4f,
    @location(5) size: vec4f,
}

struct Quad {
    @builtin(position) position: vec4f,
    @location(0) plane: vec2f,
    @location(1) @interpolate(flat) a: vec3f,
    @location(2) @interpolate(flat) b: vec3f,
    @location(3) @interpolate(flat) na: vec3f,
    @location(4) @interpolate(flat) nb: vec3f,
    @location(5) @interpolate(flat) color: vec4f,
    // Core radius, glow radius, white-hot share and world-depth flag.
    @location(6) @interpolate(flat) size: vec4f,
    // Subpixel core and glow coverage, eye fade start and end.
    @location(7) @interpolate(flat) fade: vec4f,
}

@vertex
fn capsule(s: Segment, @builtin(vertex_index) id: u32, @builtin(instance_index) instance: u32) -> Quad {
    var a = (camera.view * vec4f(s.a, 1.)).xyz;
    var b = (camera.view * vec4f(s.b, 1.)).xyz;
    // Clip before dividing by view depth. A clipped end has no joint.
    const near = .05;
    let clip_a = a.z > -near;
    let clip_b = b.z > -near;
    if clip_a && clip_b {
        var rejected: Quad;
        rejected.position = vec4f(2., 2., 2., 1.);
        return rejected;
    }
    if clip_a { a = mix(b, a, (b.z + near) / (b.z - a.z)); }
    if clip_b { b = mix(a, b, (a.z + near) / (a.z - b.z)); }
    let na = select((camera.view * vec4f(s.na, 0.)).xyz, vec3f(0.), clip_a);
    let nb = select((camera.view * vec4f(s.nb, 0.)).xyz, vec3f(0.), clip_b);

    let arms = instance >= u32(lenses.world_count);
    let lens = select(lenses.world, lenses.arms, arms);
    let nearest = min(-a.z, -b.z);
    var narrowing = 1.;
    if lens.z > 0. { narrowing = clamp(nearest / lens.z, .3, 1.); }

    // Preserve the owner's minimum footprint, including when an eye is
    // rendered at a lower resolution or through a wider projection.
    let p = camera.projection;
    let pixel_angle = max(lens.w, 2. / max(abs(p[1].y) * camera.fade_resolution.w, 1.));
    let radii = max(s.size.xy * narrowing, vec2f(.65, 2.2) * nearest * pixel_angle);
    let coverage = clamp(s.size.xy * narrowing / radii, vec2f(0., .12), vec2f(1.));
    let ap = a.xy / -a.z;
    let bp = b.xy / -b.z;
    let reach = 2.4 * radii.y / vec2f(-a.z, -b.z);
    let distance = length(bp - ap);
    let dir = select(vec2f(1., 0.), (bp - ap) / max(distance, 1e-7), distance > 1e-7);
    let across = vec2f(-dir.y, dir.x);
    let end = f32(id & 1u);
    let side = f32(id >> 1u) * 2. - 1.;
    let plane = mix(ap - dir * reach.x, bp + dir * reach.y, end)
        + across * max(reach.x, reach.y) * side;

    // All four vertices have the same W. Keep them past the current eye's
    // near plane even when the arms use a shorter projection than the world.
    var depth = max(nearest, select(lenses.near_depths.x, lenses.near_depths.y, arms));
    if p[2].w < -.5 {
        depth = max(depth, 1.02 * p[3].z / (p[2].z - 1.));
    }
    let clip = project(vec4f(plane * depth, -depth, 1.));
    return Quad(clip, plane, a, b, na, nb, s.color,
        vec4f(radii, s.size.z, select(1., 0., arms)), vec4f(coverage, lens.xy));
}

struct Light {
    @location(0) color: vec4f,
    @builtin(frag_depth) depth: f32,
}

fn peak(rgb: vec3f) -> f32 {
    return max(rgb.r, max(rgb.g, rgb.b));
}

@fragment
fn radiance(v: Quad) -> Light {
    let ray = normalize(vec3f(v.plane, -1.));
    // The two incident segments own opposite halves of the bisecting
    // plane. Only one shades a pixel exactly on a joint.
    let ra = dot(ray, v.a);
    if dot(v.na, v.na) > 0. && dot(ray * ra - v.a, v.na) < 0. { discard; }
    if dot(v.nb, v.nb) > 0. && dot(ray * dot(ray, v.b) - v.b, v.nb) >= 0. { discard; }
    let span = v.b - v.a;
    let rv = dot(ray, span);
    let den = dot(span, span) - rv * rv;
    var t = 0.;
    if den > 1e-9 { t = clamp((rv * ra - dot(span, v.a)) / den, 0., 1.); }
    let closest = v.a + span * t;
    let along = dot(ray, closest);
    if along <= 0. { discard; }
    let point = ray * along;
    let delta = closest - point;
    let d2 = dot(delta, delta);
    let d = sqrt(d2);
    let core = v.size.x;
    let glow = v.size.y;
    let hot = (1. - smoothstep(.35 * core, 1.25 * core, d)) * v.fade.x;
    let sheath = exp(-d2 / (glow * glow) * 3.2);
    let halo = exp(-d / glow * 1.7) * .25;
    let energy = mix(v.color.rgb, vec3f(1.), .75) * hot * 2.4 * (.4 + v.size.z)
        + v.color.rgb * (sheath * 1.7 + halo);
    let depth = -point.z;
    let range = camera.fade_resolution.xy;
    let fade = clamp((range.y - depth) / max(range.y - range.x, 1.), 0., 1.);
    var color = (1. - exp(-energy * v.color.a * v.fade.y)) * fade * fade;
    if v.fade.w > 0. { color *= smoothstep(v.fade.z, v.fade.w, depth); }
    if peak(color) < .003 { discard; }

    // Reconstruct the surface in this projection. View draws use only the
    // arms' depth attachment, irrespective of the world soft-particle flag.
    if camera.effects.x > .5 && v.size.w > .5 {
        let ndc = textureLoad(opaque_depth, vec2i(v.position.xy), 0) * 2. - 1.;
        let p = camera.projection;
        let denom = ndc * p[2].w - p[2].z;
        if abs(denom) > 1e-7 {
            let surface = (ndc * p[3].w - p[3].z) / denom;
            color *= smoothstep(0., max(glow * .6, .04), surface - depth);
        }
    }
    let intensity = peak(color);
    if intensity < .003 { discard; }
    // Depth-test the light at the closest point, not the near side of
    // the proxy quad. Its premultiplied sheath partially covers the sky.
    let clip = camera.projection * vec4f(point, 1.);
    return Light(vec4f(color, intensity * .45), clamp(.5 * (clip.z / clip.w + 1.), 0., 1.));
}
