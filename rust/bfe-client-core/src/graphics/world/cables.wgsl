struct Line {
    @builtin(position) clip: vec4f,
    @location(0) current: vec4f,
    @location(1) previous: vec4f,
    @location(2) color: vec3f,
}

@vertex
fn vertex(@location(0) p: vec3f, @location(1) old: vec3f, @location(2) color: vec3f) -> Line {
    let current = camera.projection * camera.view * vec4f(p, 1.);
    let previous = camera.previous_projection * camera.previous_view * vec4f(old, 1.);
    let clip = vec4f(current.xy + camera.sample_offset.xy * current.w,
                     (current.z + current.w) * .5, current.w);
    return Line(clip, current, previous, color);
}

struct Output {
    @location(0) color: vec4f,
    @location(1) motion: vec2f,
}

@fragment
fn fragment(v: Line) -> Output {
    let now = v.current.xy / max(v.current.w, 1e-6);
    let old = v.previous.xy / max(v.previous.w, 1e-6);
    let motion = select(vec2f(0.), (now - old) * vec2f(.5, -.5), v.previous.w > 0.);
    return Output(vec4f(v.color, 1.), motion);
}
