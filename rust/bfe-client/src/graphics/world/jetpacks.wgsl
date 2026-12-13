// JetpackVolume and JetpackWake use the current eye's scene projection.
// The two effects advance on their owners' clocks, independently of the eye.
@group(1) @binding(0) var opaque_depth: texture_depth_2d;
@group(2) @binding(0) var noise_field: texture_3d<f32>;
@group(2) @binding(1) var repeating: sampler;

fn project(view: vec4f) -> vec4f {
    let clip = camera.projection * view;
    return vec4f(clip.xy + camera.sample_offset.xy * clip.w, (clip.z + clip.w) * .5, clip.w);
}

fn surface_depth(pixel: vec2f) -> f32 {
    let ndc = textureLoad(opaque_depth, vec2i(pixel), 0) * 2. - 1.;
    let p = camera.projection;
    let denom = ndc * p[2].w - p[2].z;
    if abs(denom) < 1e-7 { return 1e6; }
    return (ndc * p[3].w - p[3].z) / denom;
}

struct Volume {
    @builtin(position) position: vec4f,
    @location(0) point: vec3f,
    @location(1) @interpolate(flat) eye: vec3f,
    @location(2) @interpolate(flat) extent: vec3f,
    @location(3) @interpolate(flat) curvature: vec2f,
    @location(4) @interpolate(flat) depth_plane: vec4f,
    // Radius, phase, time and hasDepth.
    @location(5) @interpolate(flat) state: vec4f,
}

@vertex
fn nozzle(@location(0) origin: vec3f, @location(1) direction: vec3f, @location(2) bend: vec3f,
          @location(3) shape: vec2f, @location(4) params: vec3f, @location(5) box: vec3f) -> Volume {
    if shape.x <= 0. || dot(direction, direction) == 0. {
        var rejected: Volume;
        rejected.position = vec4f(2., 2., 2., 1.);
        return rejected;
    }
    let forward = normalize(direction);
    var right = cross(forward, vec3f(0., 1., 0.));
    if dot(right, right) < .01 { right = cross(forward, vec3f(0., 0., 1.)); }
    right = normalize(right);
    let up = cross(forward, right);
    let curvature = vec2f(dot(bend, right), dot(bend, up));
    let jet_length = (.61 + .025 * sin(params.x * 19. + shape.y)) * params.y;
    let extent = vec3f(shape.x * 3.8 + abs(curvature), jet_length);
    let point = vec3f(box.xy * 2., box.z + .5);
    let eye = camera.eye_time.xyz - origin;
    let local_eye = vec3f(dot(eye, right), dot(eye, up), dot(eye, forward)) / extent;
    let scaled = point * extent;
    let world = origin + right * scaled.x + up * scaled.y + forward * scaled.z;

    // View depth is affine in box space. Project its axes once for all 28 samples.
    let z = -transpose(camera.view)[2];
    let axes = vec3f(dot(z.xyz, right), dot(z.xyz, up), dot(z.xyz, forward));
    let plane = vec4f(axes * extent, dot(z, vec4f(origin, 1.)));
    return Volume(project(camera.view * vec4f(world, 1.)), point, local_eye, extent, curvature,
                  plane, vec4f(shape, params.x, params.z));
}

fn density_noise(p: vec3f) -> f32 {
    // The repeating 32-cubed field has one level and linear filtering on all three axes.
    return textureSampleLevel(noise_field, repeating, p / 32., 0.).r;
}

@fragment
fn flame(v: Volume, @builtin(front_facing) front: bool) -> @location(0) vec4f {
    let lower = vec3f(-1., -1., 0.);
    let upper = vec3f(1.);
    let inside = all(v.eye > lower) && all(v.eye < upper);
    // Shade the entering face once, or the exit when this eye is inside.
    if inside == front { discard; }
    let ray = normalize(v.point - v.eye);
    let inv = 1. / (ray + 1e-7);
    let a = (lower - v.eye) * inv;
    let b = (upper - v.eye) * inv;
    let lo = min(a, b);
    let hi = max(a, b);
    let start = max(0., max(lo.x, max(lo.y, lo.z)));
    let finish = min(hi.x, min(hi.y, hi.z));
    if finish <= start { discard; }

    var surface = 1e6;
    if camera.effects.x > .5 && v.state.w > .5 {
        surface = surface_depth(v.position.xy);
    }
    let radius = v.state.x;
    let seed = v.state.y;
    let time = v.state.z;
    let step_size = (finish - start) / 28.;
    let meters = length(ray * v.extent) * step_size;
    var emission = vec3f(0.);
    var transmission = 1.;
    // Fixed midpoints keep the density field stable across both eyes.
    for (var i = 0u; i < 28u; i++) {
        let p = v.eye + ray * (start + (f32(i) + .5) * step_size);
        let depth = dot(v.depth_plane, vec4f(p, 1.));
        if depth > surface { break; }
        let z = clamp(p.z, 0., 1.);
        let spread = smoothstep(.025, .30, z);
        let xy = p.xy * v.extent.xy;
        let field = vec3f(xy * 42., z * 9. - time * 28. + seed);
        let coarse = density_noise(field);
        let fine = density_noise(field * 2.31 + vec3f(7., 13., -time * 3.));
        let eddy = vec2f(sin(z * 13. - time * 5. + seed), cos(z * 17. - time * 4. + seed));
        let center = v.curvature * z * z + eddy * radius * .20 * spread * z;
        let r = radius * (.90 + spread * 1.1) * (1. - .66 * smoothstep(.48, 1., z));
        let radial = length(xy - center) / max(r, .001);
        let breakup = (coarse - .46) * 1.55 + (fine - .5) * .50;
        let body = 1. - smoothstep(.45, 1.12, radial + breakup * spread);
        let tail = 1. - smoothstep(.53 + coarse * .18, .89 + fine * .10, z);
        let lip = smoothstep(0., .012, z);
        let core = exp(-radial * radial * 3.2) * (1. - smoothstep(.26, .76, z))
            * (.84 + .16 * cos(z * 51. - time * 12. + seed));
        let density = (body * (4. + coarse * 8.) * tail + core * 42.) * lip
            * smoothstep(0., .014, surface - depth);
        let alpha = 1. - exp(-density * meters);
        let color = mix(vec3f(1.5, .32 + fine * .24, .018), vec3f(2.5, 2.15, 1.6), core)
            + vec3f(.12, .08, .02) * body * coarse;
        emission += transmission * (alpha * color + vec3f(1., .88, .63) * core * lip * meters * 14.);
        transmission *= 1. - alpha;
        if transmission < .02 { break; }
    }
    let opacity = 1. - transmission;
    if opacity < .003 { discard; }
    return vec4f(emission, opacity);
}

struct Wake {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    // Age, seed, opacity and seconds since birth.
    @location(1) @interpolate(flat) state: vec4f,
    @location(2) @interpolate(flat) depth: f32,
    @location(3) @interpolate(flat) kind: f32,
}

@vertex
fn wake(@location(0) birth: vec4f, @location(1) flow: vec4f, @location(2) axis: vec4f,
        @location(3) style: vec2f, @location(4) params: vec3f,
        @builtin(vertex_index) id: u32) -> Wake {
    if flow.w <= 0. || axis.w <= 0. || dot(axis.xyz, axis.xyz) == 0. {
        var rejected: Wake;
        rejected.position = vec4f(2., 2., 2., 1.);
        return rejected;
    }
    let seconds = max(0., params.x - birth.w);
    let age = clamp(seconds / flow.w, 0., 1.);
    let smoke = params.y == 1.;
    let ember = params.y == 2.;
    let drag = params.z;
    let direction = normalize(axis.xyz);
    let basis = select(vec3f(0., 1., 0.), vec3f(1., 0., 0.), abs(direction.y) > .9);
    let tangent = normalize(cross(direction, basis));
    let bitangent = cross(direction, tangent);
    let seed = style.x;
    let curl = axis.w * select(.7, 1.8, smoke) * age;
    let phase = seed + seconds * (3. + fract(seed) * 4.);
    let vortex = tangent * (sin(phase) - sin(seed))
        + bitangent * (cos(phase * 1.31) - cos(seed * 1.31));
    var at = birth.xyz + flow.xyz * ((1. - exp(-drag * seconds)) / drag) + vortex * curl;
    at.y += seconds * seconds * select(.35, -1., ember);
    if smoke { at += vec3f(.10, 0., -.07) * seconds * seconds; }

    let view = camera.view * vec4f(at, 1.);
    let motion = (camera.view * vec4f(flow.xyz, 0.)).xy;
    let along = normalize(motion + .0001);
    let across = vec2f(along.y, -along.x);
    let radius = axis.w * select(mix(.65, select(1.5, 2., smoke), age), 1., ember);
    let stretch = select(select(2.2, 1.35, smoke), 3.8, ember);
    let twist = select(sin(seed + age * 2.) * .65, 0., ember);
    // PlaneGeometry(2,2) in strip order 0, 2, 1, 3.
    let uv = vec2f(f32(id >> 1u), 1. - f32(id & 1u));
    let corner = uv * 2. - 1.;
    let p = corner * cos(twist) + vec2f(corner.y, -corner.x) * sin(twist);
    let offset = across * p.x * radius + along * p.y * radius * stretch;
    return Wake(project(view + vec4f(offset, 0., 0.)), uv, vec4f(age, seed, style.y, seconds),
                -view.z, params.y);
}

@fragment
fn wisp(v: Wake) -> @location(0) vec4f {
    let age = v.state.x;
    let seed = v.state.y;
    let smoke = v.kind == 1.;
    let ember = v.kind == 2.;
    let q = v.uv * 2. - 1.;
    let radial = max(0., 1. - dot(q, q));
    var alpha = radial * radial * smoothstep(0., .08, age) * pow(1. - age, 1.5);
    var color: vec3f;
    if ember {
        color = mix(vec3f(1.6, .75, .19), vec3f(.7, .16, .025), age);
    } else {
        var p = v.uv * vec2f(5., 8.) + vec2f(seed, -v.state.w * 2.);
        let bend = noise(p * .53 + seed) - .5;
        p.x += bend * 1.4;
        let detail = noise(p) * .6 + noise(p * 2.03 + 7.1) * .4;
        let filament = 1. - smoothstep(.08, .48, abs(q.x + bend * .8 + sin(q.y * 4. + seed + age * 2.) * .23));
        if smoke {
            alpha *= smoothstep(.24, .69, detail) * mix(.25, 1., filament);
            color = mix(vec3f(.25, .27, .29), vec3f(.47, .45, .40), detail)
                + vec3f(.09, .035, .006) * pow(1. - age, 5.);
        } else {
            alpha *= smoothstep(.14, .65, detail) * mix(.45, 1., filament);
            let heat = 1. - smoothstep(.20, .85, age);
            color = mix(vec3f(.28, .10, .035), vec3f(2.1, .72, .08), heat)
                + vec3f(1.2, .82, .3) * pow(detail, 3.) * heat;
        }
    }
    alpha *= v.state.z * smoothstep(.2, .8, v.depth);
    if camera.effects.x > .5 {
        alpha *= smoothstep(0., select(.14, .035, ember), surface_depth(v.position.xy) - v.depth);
    }
    if alpha < .0015 { discard; }
    let range = camera.fog_range_lights.xy;
    let fog = clamp((v.depth - range.x) / max(1., range.y - range.x), 0., 1.);
    if smoke { return vec4f(mix(color, camera.fog.rgb, fog), alpha); }
    alpha *= 1. - fog;
    return vec4f(color * alpha, alpha);
}
