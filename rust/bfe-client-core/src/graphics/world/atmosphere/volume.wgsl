// Half-resolution steam. Sample in GL's lower-left convention before
// converting the chosen texel to WebGPU coordinates. At exactly 2:1 a
// half-size pixel center lies on full-size texel boundaries on both axes.
fn lower_left(pixel: vec2f, size: vec2f) -> vec2f {
    return vec2f(pixel.x, size.y - pixel.y) / size;
}

fn texel_at(pixel: vec2i, size: vec2u) -> vec2i {
    let last = vec2i(size) - 1;
    return clamp(vec2i(pixel.x, last.y - pixel.y), vec2i(0), last);
}

fn depth_at(uv: vec2f) -> f32 {
    let size = textureDimensions(opaque_depth);
    let pixel = texel_at(vec2i(floor(uv * vec2f(size))), size);
    return linear_depth(textureLoad(opaque_depth, pixel, 0));
}

struct Volume {
    @builtin(position) position: vec4f,
    @location(0) point: vec3f,
    @location(1) @interpolate(flat) eye: vec3f,
    @location(2) @interpolate(flat) origin_kind: vec4f,
    @location(3) @interpolate(flat) right: vec3f,
    @location(4) @interpolate(flat) up: vec3f,
    @location(5) @interpolate(flat) forward: vec3f,
    @location(6) @interpolate(flat) extent: vec3f,
}

@vertex
fn vent(@location(0) corner: vec3f, @builtin(instance_index) index: u32) -> Volume {
    let box_data = steam.vents[index];
    let up = normalize(box_data.direction.xyz);
    let right = vent_right(up);
    let forward = cross(right, up);
    let point = corner + vec3f(0., .5, 0.);
    let extent = box_data.extent.xyz;
    let origin = box_data.origin_kind.xyz;
    let relative = camera.eye_time.xyz - origin;
    let eye = vec3f(dot(relative, right), dot(relative, up), dot(relative, forward)) / extent;
    let world = origin + right * point.x * extent.x + up * point.y * extent.y + forward * point.z * extent.z;
    return Volume(project(camera.view * vec4f(world, 1.)), point, eye, box_data.origin_kind,
                  right, up, forward, extent);
}

fn world_at(v: Volume, p: vec3f) -> vec3f {
    return v.origin_kind.xyz + v.right * p.x * v.extent.x + v.up * p.y * v.extent.y
        + v.forward * p.z * v.extent.z;
}

fn field_at(p: vec3f) -> f32 {
    // The repeating field has one level, including in divergent march steps.
    return textureSampleLevel(noise_field, repeating, p / 32., 0.).r;
}

@fragment
fn volume(v: Volume) -> @location(0) vec4f {
    let ray = normalize(v.point - v.eye);
    let inv = 1. / (ray + 1e-7);
    let a = (vec3f(-.5, 0., -.5) - v.eye) * inv;
    let b = (vec3f(.5, 1., .5) - v.eye) * inv;
    let lo = min(a, b);
    let hi = max(a, b);
    let depth_rate = -(camera.view * vec4f(world_at(v, v.eye + ray) - camera.eye_time.xyz, 0.)).z;
    let start = max(max(0., max(lo.x, max(lo.y, lo.z))), linear_depth(0.) / max(depth_rate, 1e-5));
    let finish = min(hi.x, min(hi.y, hi.z));
    if finish <= start { discard; }

    var stop = 1e6;
    if steam.clocks.y > .5 {
        let size = ceil(camera.fade_resolution.zw * .5);
        stop = depth_at(lower_left(v.position.xy, size));
    }
    let time = steam.clocks.x;
    let origin = v.origin_kind.xyz;
    let kind = v.origin_kind.w;
    let samples = select(select(18u, 12u, distance(camera.eye_time.xyz, origin) > 35.), 24u, kind > 2.5);
    let step_size = (finish - start) / f32(samples);
    let meters = length(ray * v.extent) * step_size;
    var trans = 1.;
    var color = vec3f(0.);
    for (var i = 0u; i < samples; i++) {
        let p = v.eye + ray * (start + (f32(i) + .5) * step_size);
        let world = world_at(v, p);
        let depth = -(camera.view * vec4f(world, 1.)).z;
        if depth > stop { break; }
        let local = p * v.extent;
        let height = p.y;
        let bend = vec2f(sin(local.y * .9 - time * .7 + origin.x),
                         cos(local.y * .7 - time * .6 + origin.z)) * local.y * .13;
        var radius = select(mix(.09, .75, height), v.extent.x * (.1 + .25 * height), kind < .5);
        if kind > 1.5 { radius = v.extent.x * .37; }
        let radial = length(local.xz - bend) / max(radius, .05);
        if radial >= 1.81 { continue; }
        let flow = world * 2.4 - v.up * time * select(3.6, 1.15, kind < .5)
            + vec3f(time * .16, 0., time * .11);
        let n = field_at(flow);
        let fine = field_at(flow * 2.07 + vec3f(11., 7., 3.));
        let edge = 1. - smoothstep(.35, 1.25, radial + (n - .5) * 1.1);
        let breakup = smoothstep(.28, .66, n * .72 + fine * .28);
        var density = edge * breakup * smoothstep(0., .055, height) * (1. - smoothstep(.45, 1., height));
        density *= select(select(.16, 1.7, kind < 1.5), .65, kind < .5);
        if density <= 0. { continue; }
        let light = clamp(.65 + (field_at(flow + vec3f(0., 2., 0.)) - n) * 1.2, .45, 1.);
        var tint = vec3f(.78, .84, .91) * light;
        if kind < .5 { tint += vec3f(.14, .045, 0.) * exp(-local.y * 1.8); }
        if kind < 2.5 {
            for (var j = 0u; j < 8u; j++) {
                let wake = steam.wakes[j];
                let age = time - wake.w;
                if age >= 0. && age < 2. {
                    let motion = steam.motion[j];
                    let r = length(wake_delta(world, wake, motion, age));
                    let wake_radius = .55 + age * .42;
                    let strength = motion.w * exp(-age * 1.8);
                    density *= wake_fade(r * r, wake_radius, strength);
                    let rim = (r - wake_radius) * 3.;
                    density *= 1. + .35 * strength * exp(-rim * rim) * n;
                }
            }
        }
        density *= smoothstep(0., .12, stop - depth);
        let alpha = 1. - exp(-density * meters);
        color += trans * alpha * tint;
        trans *= 1. - alpha;
        if trans < .035 { break; }
    }
    if 1. - trans < .002 { discard; }
    return vec4f(color, 1. - trans);
}

@vertex
fn screen(@builtin(vertex_index) id: u32) -> @builtin(position) vec4f {
    return vec4f(plane_uv(id) * 2. - 1., .5, 1.);
}

@fragment
fn composite(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let size = textureDimensions(image);
    let uv = lower_left(position.xy, camera.fade_resolution.zw);
    let pixel = uv * vec2f(size) - .5;
    let base = vec2i(floor(pixel));
    let f = fract(pixel);
    let depth = surface(position.xy);
    var total = 0.;
    var color = vec4f(0.);
    // Each of the four bilinear taps is gated by the full-resolution
    // depth at that tap. Hard foreground silhouettes stay sharp.
    for (var y = 0; y < 2; y++) {
        for (var x = 0; x < 2; x++) {
            let offset = vec2i(x, y);
            let at = base + offset;
            let neighbor = depth_at((vec2f(at) + .5) / vec2f(size));
            let weight = mix(1. - f, f, vec2f(offset));
            let w = weight.x * weight.y * exp(-abs(depth - neighbor) * 4. / max(1., depth * .02));
            color += textureLoad(image, texel_at(at, size), 0) * w;
            total += w;
        }
    }
    if total < .001 { discard; }
    return color / total;
}
