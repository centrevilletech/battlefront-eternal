@group(1) @binding(1) var filtering: sampler;
@group(1) @binding(2) var albedo: texture_2d<f32>;

struct Varyings {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) tint: vec4f,
    @location(2) depth: f32,
    @location(3) distance_to_leaf: f32,
    @location(4) current: vec4f,
    @location(5) previous: vec4f,
}

fn previous_basis() -> Basis {
    // Headsets currently publish each eye as its own previous pose. Keep
    // the same central basis on both sides of that reprojection.
    if head.up_stereo.w > .5 { return head; }
    let rot = transpose(camera.previous_view);
    return Basis(camera.previous_eye, vec4f(rot[0].xyz, head.right_end.w),
        vec4f(rot[1].xyz, 0.), vec4f(rot[2].xyz, 0.));
}

fn project(now: vec3f, old: vec3f, uv: vec2f, tint: vec4f, range: f32) -> Varyings {
    let view = camera.view * vec4f(now, 1.);
    let current = camera.projection * view;
    let previous = camera.previous_projection * camera.previous_view * vec4f(old, 1.);
    let clip = vec4f(current.xy + camera.sample_offset.xy * current.w,
                     (current.z + current.w) * .5, current.w);
    return Varyings(clip, uv, tint, -view.z, range, current, previous);
}

@vertex
fn vertex(v: Card) -> Varyings {
    let p = placement(v.id);
    let now = pose(v, p, head);
    let old = pose(v, p, previous_basis());
    let tint = v.color * vec4f(p.tint, now.fade);
    var out = project(now.world, old.world, v.uv, tint, 0.);
    if tint.a <= card_cutoff { out.clip = outside_clip; }
    return out;
}

fn tree_position(center: vec3f, size: vec2f, corner: vec2f, basis: Basis) -> vec3f {
    let sway = sin(basis.eye_time.w * 1.2 + center.x * .7 + center.z * .5) * .035;
    let offset = (corner + vec2f(sway * (corner.y + .5), 0.)) * size;
    return center + basis.right_end.xyz * offset.x + basis.up_stereo.xyz * offset.y;
}

@vertex
fn canopy(@builtin(vertex_index) i: u32, @builtin(instance_index) id: u32) -> Varyings {
    let a = rows[2u * id];
    let b = rows[2u * id + 1u];
    let size = vec2f(a.w, b.x);
    let corner = vec2f(f32(i & 1u), f32(i >> 1u)) - .5;
    let uv = vec2f(corner.x + .5, .5 - corner.y);
    let now = tree_position(a.xyz, size, corner, head);
    let old = tree_position(a.xyz, size, corner, previous_basis());
    return project(now, old, uv, vec4f(b.yzw, 1.), distance(a.xyz, camera.eye_time.xyz));
}

struct Output {
    @location(0) color: vec4f,
    @location(1) motion: vec2f,
}

fn pixel(v: Varyings, rgb: vec3f, coverage: f32) -> Output {
    let now = v.current.xy / max(v.current.w, 1e-6);
    let old = v.previous.xy / max(v.previous.w, 1e-6);
    let motion = select(vec2f(0.), (now - old) * vec2f(.5, -.5), v.previous.w > 0.);
    // These are unlit MeshBasicMaterial cards. Their colour already contains
    // the patch's baked light and uses the distant scene's linear fog.
    let fog = camera.fog_range_lights.xy;
    let amount = select(0., clamp((v.depth - fog.x) / max(1., fog.y - fog.x), 0., 1.), fog.y > fog.x);
    return Output(vec4f(mix(rgb, camera.fog.rgb, amount), coverage), motion);
}

@fragment
fn fragment(v: Varyings) -> Output {
    let base = textureSampleBias(albedo, filtering, v.uv, camera.sample_offset.z) * v.tint;
    // The multisampled pass turns this ramp into per-sample coverage.
    // A single-sample pass still discards holes before writing depth.
    let coverage = smoothstep(card_cutoff, card_cutoff + max(fwidth(base.a), 1e-6), base.a);
    if coverage <= 0. { discard; }
    return pixel(v, base.rgb, coverage);
}

@fragment
fn tree_fragment(v: Varyings) -> Output {
    let leaf = textureSampleBias(albedo, filtering, v.uv, camera.sample_offset.z);
    let coverage = clamp((leaf.a - .42) / max(fwidth(leaf.a), .025) + .5, 0., 1.);
    if coverage < .01 || !tree_detail(v.clip.xy, v.distance_to_leaf) { discard; }
    return pixel(v, leaf.rgb * v.tint.rgb, coverage);
}
