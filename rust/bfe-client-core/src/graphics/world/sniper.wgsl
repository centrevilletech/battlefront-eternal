// The same world-space publication is projected independently for each eye.
@group(1) @binding(0) var opaque_depth: texture_depth_2d;

fn project(view: vec4f) -> vec4f {
    let clip = camera.projection * view;
    return vec4f(clip.xy + camera.sample_offset.xy * clip.w, .5 * (clip.z + clip.w), clip.w);
}

fn corner(id: u32) -> vec2f {
    return vec2f(f32(id & 1u), f32(id >> 1u)) * 2. - 1.;
}

fn peak(c: vec3f) -> f32 {
    return max(c.r, max(c.g, c.b));
}

struct Trace {
    @location(0) head: vec3f,
    @location(1) tail: vec3f,
    @location(2) color: vec4f,
    @location(3) size: vec4f, // core, glow, kind, seed
    @location(4) misc: vec4f, // age, opacity or fade-in, tail offset, near puff
    @location(5) pixel_angle: f32,
}

struct Quad {
    @builtin(position) position: vec4f,
    @location(0) plane: vec2f,
    @location(1) @interpolate(flat) head: vec3f,
    @location(2) @interpolate(flat) tail: vec3f,
    @location(3) @interpolate(flat) color: vec4f,
    @location(4) @interpolate(flat) size: vec4f,
    @location(5) @interpolate(flat) misc: vec4f,
    @location(6) @interpolate(flat) coverage: vec2f,
}

// Cover the slant of the outermost ray, including at the edge of a wide eye.
fn extent(p: vec2f, depth: f32, reach: f32) -> f32 {
    let k = min(reach / depth, .9);
    let l = length(p);
    return (k * k * l + k * sqrt(max(1. + l * l - k * k, 0.))) / (1. - k * k);
}

@vertex
fn streak(s: Trace, @builtin(vertex_index) id: u32) -> Quad {
    var h = (camera.view * vec4f(s.head, 1.)).xyz;
    var t = (camera.view * vec4f(s.tail, 1.)).xyz;
    let original_tail = t;
    const near = .06;
    if h.z > -near && t.z > -near {
        var rejected: Quad;
        rejected.position = vec4f(2., 2., 2., 1.);
        return rejected;
    }
    if h.z > -near { h = mix(t, h, (t.z + near) / (t.z - h.z)); }
    if t.z > -near { t = mix(h, t, (h.z + near) / (h.z - t.z)); }

    // Keep the published footprint and expand subpixel traces if the
    // current eye or dynamic render scale would otherwise undersample them.
    let nearest = min(-h.z, -t.z);
    let pixels = abs(camera.projection[1].y) * camera.fade_resolution.w;
    let pixel = nearest * max(s.pixel_angle, 2. / max(pixels, 1.));
    let vapour = s.size.z > .5 && s.size.z < 1.5;
    let core = max(s.size.x, pixel * .75);
    let glow = select(max(s.size.y, pixel * 2.5), s.size.y, vapour);
    let energy = select(clamp(s.size.y / max(glow, 1e-8), .08, 1.), 1., vapour);
    let coverage = vec2f(clamp(s.size.x / core, 0., 1.), energy);

    // Bound each profile at its fragment cutoff before expanding the quad.
    let brightness = s.color.a * energy;
    var reach: f32;
    if vapour {
        let density = 1.3 * (.9 * s.color.a + .6 * s.misc.y);
        reach = glow * .5 * sqrt(log(max(density / .0019, 1.)) / 1.6);
    } else if s.size.z < .5 {
        reach = glow * max(2., .5 * log(max(392. * brightness, 1.)));
    } else {
        reach = glow * sqrt(log(max(1790. * brightness, 1.)) * .651);
    }
    let hp = h.xy / -h.z;
    let tp = t.xy / -t.z;
    let rh = extent(hp, -h.z, reach);
    let rt = extent(tp, -t.z, reach);
    let len = length(tp - hp);
    let dir = select(vec2f(1., 0.), (tp - hp) / max(len, 1e-7), len > 1e-7);
    let c = corner(id);
    let plane = mix(hp - dir * rh, tp + dir * rt, c.x * .5 + .5)
        + vec2f(-dir.y, dir.x) * max(rh, rt) * c.y;
    // A clipped tail still measures noise and fade from the original start.
    let misc = s.misc + vec4f(0., 0., length(t - original_tail), 0.);
    var clip = project(vec4f(plane * nearest, -nearest, 1.));
    // A headset near plane may be farther than the trace's clip distance.
    // Only the proxy is clamped here. The fragment supplies the actual depth.
    clip.z = max(clip.z, 0.);
    return Quad(clip, plane, h, t, s.color, vec4f(core, glow, s.size.zw), misc, coverage);
}

fn hash12(p: vec2f) -> f32 {
    var q = fract(p.xyx * .1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn noise(p: vec2f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3. - 2. * f);
    return mix(mix(hash12(i), hash12(i + vec2f(1., 0.)), u.x),
               mix(hash12(i + vec2f(0., 1.)), hash12(i + 1.), u.x), u.y);
}

fn fbm(p: vec2f) -> f32 {
    return noise(p) * .55 + noise(p * 2.13 + 7.1) * .3 + noise(p * 4.37 + 3.7) * .15;
}

struct Light {
    @location(0) color: vec4f,
    @builtin(frag_depth) depth: f32,
}

@fragment
fn radiance(v: Quad) -> Light {
    let ray = normalize(vec3f(v.plane, -1.));
    let span = v.tail - v.head;
    let rv = dot(ray, span);
    let vv = dot(span, span);
    let den = vv - rv * rv;
    var s = 0.;
    if den > 1e-6 {
        s = clamp((rv * dot(ray, v.head) - dot(span, v.head)) / den, 0., 1.);
    }
    let closest = v.head + span * s;
    let along = dot(ray, closest);
    if along <= 0. { discard; }
    let point = ray * along;
    let delta = closest - point;
    let d2 = dot(delta, delta);
    let d = sqrt(d2);
    let len = sqrt(vv);
    let m = v.misc.z + (1. - s) * len;
    let age = v.misc.x;
    let kind = v.size.z;
    let seed = v.size.w;
    let rgb = v.color.rgb;
    let depth = -point.z;
    let range = camera.fade_resolution.xy;
    let fade = clamp((range.y - depth) / max(range.y - range.x, 1.), 0., 1.);
    let eye = select(smoothstep(.3, 2.5, depth), smoothstep(.08, .3, depth), v.misc.w > .5);
    let keep = fade * fade * eye;
    if keep <= 0. { discard; }

    // Red traces retain a narrower hot core and a stronger coloured sheath.
    let red = clamp((rgb.r - max(rgb.g, rgb.b)) * 1.2, 0., 1.);
    let white = mix(rgb, vec3f(1.), mix(.45, .85, red));
    let thin = v.size.x * mix(1., .45, red);
    let boost = mix(1., 1.7, red);
    var energy: vec3f;
    var cover = 0.;
    if kind < .5 {
        let glow = v.size.y;
        let axial = select(1., abs(rv) / max(len, .0001), vv > 1e-8);
        let hot = (1. - smoothstep(thin * .5, thin * 1.15, d)) * v.coverage.x;
        let sheath = exp(-d2 / (glow * glow) * 2.6) * (1. + .4 * axial);
        let halo = exp(-d / glow * 2.) * .32;
        let pulse = 1. + .35 * exp(-age * 2.5) * sin(m * .8 - age * 70. + seed * 6.28);
        let shimmer = .9 + .1 * sin(camera.eye_time.w * 83. + seed * 40. + m * .3);
        energy = (white * hot * 2.2 + rgb * (sheath * 2. + halo) * boost) * pulse * shimmer;
        energy *= v.color.a * v.coverage.y;
    } else if kind < 1.5 {
        let radius = v.size.y * .5;
        let body = exp(-d2 / (radius * radius) * 1.6);
        // Reject faint vapour before evaluating the two noise fields.
        if body * 1.3 * keep * (v.color.a * .9 + v.misc.y * .6) < .002 { discard; }
        let tear = fbm(vec2f(m * .42 + seed * 31., age * .55));
        let wisp = fbm(vec2f(m * 1.6 - seed * 7., d / radius * 1.7 - age * 1.2));
        let density = body * smoothstep(.18, .72, tear + .42 - age * .22) * (.55 + .75 * wisp);
        cover = clamp(density * v.misc.y, 0., 1.);
        energy = rgb * density * v.color.a * .9;
    } else {
        let taper = mix(1., .25, s);
        let core = thin * taper;
        let glow = v.size.y * mix(1., .5, s) * mix(1., 1.25, red);
        let hot = (1. - smoothstep(core * .5, core * 1.2, d)) * v.coverage.x;
        let sheath = exp(-d2 / (glow * glow) * 2.4);
        energy = (white * hot * 2. + rgb * sheath * 2. * boost) * v.color.a * taper * v.coverage.y;
    }
    if kind < .5 || kind > 1.5 {
        energy *= smoothstep(0., max(v.misc.y, .001), m);
    }
    let light = (1. - exp(-energy)) * keep;
    cover *= keep;
    let haze = mix(vec3f(.62, .66, .72), rgb, .18) * cover * .55;
    let shade = select(mix(.5, .62, red), .5, kind > .5 && kind < 1.5);
    var color = vec4f(light + haze, max(peak(light) * shade, cover * .6));
    if max(peak(color.rgb), color.a) < .002 { discard; }

    // Reconstruct the opaque surface with the current eye's projection.
    let p = camera.projection;
    if camera.effects.x > .5 {
        let ndc = textureLoad(opaque_depth, vec2i(v.position.xy), 0) * 2. - 1.;
        let denom = ndc * p[2].w - p[2].z;
        if abs(denom) > 1e-7 {
            let surface = (ndc * p[3].w - p[3].z) / denom;
            color *= smoothstep(0., max(v.size.y * .8, .05), surface - depth);
            if max(peak(color.rgb), color.a) < .002 { discard; }
        }
    }
    let clip = p * vec4f(point, 1.);
    return Light(color, clamp(.5 * (clip.z / clip.w + 1.), 0., 1.));
}

struct Flare {
    @builtin(position) position: vec4f,
    @location(0) corner: vec2f,
    @location(1) @interpolate(flat) color: vec4f,
    @location(2) @interpolate(flat) params: vec2f,
}

@vertex
fn flare(@location(0) center: vec3f, @location(1) axis: vec3f,
         @location(2) color: vec4f, @location(3) params: vec4f,
         @builtin(vertex_index) id: u32) -> Flare {
    let c = corner(id);
    let radius = params.x;
    var view: vec4f;
    if dot(axis, axis) > .25 {
        let a = normalize(axis);
        let up = select(vec3f(1., 0., 0.), vec3f(0., 1., 0.), abs(a.y) < .9);
        let u = normalize(cross(a, up));
        let v = cross(a, u);
        view = camera.view * vec4f(center + (u * c.x + v * c.y) * radius, 1.);
    } else {
        // Pull camera-facing flashes off their wall, then rotate in this eye.
        let p = (camera.view * vec4f(center, 1.)).xyz;
        let pull = min(radius * .6, max(-p.z - .1, 0.));
        let cs = cos(params.w);
        let sn = sin(params.w);
        let turn = mat2x2f(cs, sn, -sn, cs) * c;
        view = vec4f(p - p / max(length(p), 1e-7) * pull + vec3f(turn * radius, 0.), 1.);
    }
    return Flare(project(view), c, color, params.yz);
}

@fragment
fn flash(v: Flare) -> @location(0) vec4f {
    let r = length(v.corner);
    if r > 1. { discard; }
    var energy: vec3f;
    if v.params.y < .5 {
        let core = exp(-r * r * 60.) * 2.4;
        let bloom = exp(-r * 5.) * .8;
        // cos(2 * atan2(y, x)) with a defined value at the centre.
        let star = 1. - 2. * v.corner.y * v.corner.y / max(dot(v.corner, v.corner), 1e-12);
        let rays = pow(abs(star), 48.) * exp(-r * 3.2) * 1.3;
        energy = vec3f(core) + v.color.rgb * (bloom + rays);
    } else {
        let width = max(v.params.x, .02);
        let band = (r - (1. - width)) / width;
        energy = mix(v.color.rgb, vec3f(1.), .35) * exp(-band * band) * 1.6;
    }
    energy *= v.color.a * (1. - smoothstep(.85, 1., r));
    let color = 1. - exp(-energy);
    if peak(color) < .002 { discard; }
    return vec4f(color, 0.);
}
