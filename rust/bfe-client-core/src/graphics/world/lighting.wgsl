// Same aligned slots as bfe_render::shader::LIGHT2_BLOCK. A 2004 scene binds
// a zeroed block. These lights remain active with shadow rendering disabled.
struct MapLights {
    back_direction: vec4f,
    back_color: vec4f,
    metadata: vec4f,
    region_inverse: array<mat4x4f, 32>,
    region_half: array<vec4f, 32>,
    region_top: array<vec4f, 32>,
    region_bottom: array<vec4f, 32>,
    region_dir: array<vec4f, 32>,
    region_color: array<vec4f, 32>,
    region_sphere: array<vec4f, 32>,
    near_fog_color: vec4f,
    near_fog_range: vec4f,
    terrain_light: vec4f,
    local_meta: vec4f,
    local_sphere: array<vec4f, 64>,
    local_color: array<vec4f, 64>,
    local_dir: array<vec4f, 64>,
    local_grid: vec4f,
    local_cells: array<vec4f, 64>,
    region_grid: vec4f,
    region_cells: array<vec4f, 64>,
    local_index: array<vec4f, 192>,
}
@group(2) @binding(3) var<uniform> map_lights: MapLights;
@group(2) @binding(6) var far_scene: texture_2d<f32>;

fn sunlight_at(position: vec3f, facet: vec3f) -> f32 {
    if map_lights.metadata.z > 0. { return 1.; }
    return visibility_at(position, facet, false);
}

fn unit_visibility(position: vec3f) -> f32 {
    return visibility_at(position, vec3f(0.), true);
}

fn unit_shade(position: vec3f) -> f32 {
    if map_lights.terrain_light.y < .5 { return 1.; }
    let level = map_lights.terrain_light.w;
    return mix(select(.5, level, level >= 0.), 1., unit_visibility(position));
}

// pack_light_grids stores first * 128 + count in each cell. Without a
// grid the slots are consecutive, including for maps with no lights.
fn light_run(position: vec3f, regions: bool) -> vec2u {
    let grid = select(map_lights.local_grid, map_lights.region_grid, regions);
    let count = select(map_lights.local_meta.x, map_lights.metadata.x, regions);
    if grid.w == 0. { return vec2u(0u, u32(count)); }
    let cell = (position.xz - grid.xy) * grid.z;
    if any(cell < vec2f(0.)) || any(cell >= vec2f(grid.w)) { return vec2u(0u); }
    let index = u32(cell.y) * u32(grid.w) + u32(cell.x);
    let values = select(map_lights.local_cells[index/4u], map_lights.region_cells[index/4u], regions);
    let packed = u32(values[index%4u]);
    return vec2u(packed / 128u, packed % 128u);
}
fn light_slot(entry: u32, side: f32) -> u32 {
    if side == 0. { return entry; }
    return u32(map_lights.local_index[entry / 4u][entry % 4u]);
}

struct RegionLight {
    ambient: vec3f,
    scale: vec2f,
    direct: vec3f,
    shade: f32,
    spec_direction: vec3f,
    spec_color: vec3f,
}
fn regional_light(p: vec3f, n: vec3f, ambient: vec3f, moving: bool, receive: bool, facet: vec3f) -> RegionLight {
    var light = RegionLight(ambient, vec2f(1.), vec3f(0.), 0., vec3f(0., -1., 0.), vec3f(0.));
    let run = light_run(p, true);
    for (var i = 0u; i < run.y; i++) {
        let r = light_slot(run.x + i, map_lights.region_grid.w);
        let bound = map_lights.region_sphere[r];
        let delta = p - bound.xyz;
        if dot(delta, delta) > bound.w * bound.w { continue; }
        let local = (map_lights.region_inverse[r] * vec4f(p, 1.)).xyz;
        let extent = map_lights.region_half[r];
        let d = extent.xyz - abs(local);
        let inside = select(min(d.x, min(d.y, d.z)), extent.x - length(local), extent.y < 0.);
        let weight = clamp(inside / max(.01, extent.w) + .5, 0., 1.);
        if weight == 0. { continue; }
        let top = map_lights.region_top[r];
        let bottom = map_lights.region_bottom[r];
        let color = map_lights.region_color[r];
        if color.w > .5 || top.w < 1. { light.shade = max(light.shade, weight); }
        // Static geometry keeps its authored ambient. Only moving surfaces
        // get the shade volumes' ambient and global light overrides.
        if moving {
            light.scale = min(light.scale, mix(vec2f(1.), vec2f(top.w, bottom.w), weight));
            if color.w > .5 {
                let hemi = mix(bottom.rgb, top.rgb, .5 + n.y * .5);
                light.ambient = mix(light.ambient, hemi, weight);
            }
        }
        let direction = map_lights.region_dir[r];
        if direction.w > .5 {
            var visibility = weight;
            if receive && f32(r + 1u) == map_lights.metadata.z {
                visibility *= visibility_at(p, facet, false);
            }
            let energy = color.rgb * visibility;
            light.direct += energy * max(0., dot(n, -direction.xyz));
            // The game accumulates overlapping region colors and keeps
            // the direction from the final matching light.
            light.spec_direction = direction.xyz;
            light.spec_color += energy;
        }
    }
    return light;
}

fn peak(v: vec3f) -> f32 { return max(v.x, max(v.y, v.z)); }

// The 2005 actor shader adds the four strongest points. Static surfaces
// take just the strongest point. Both also receive the strongest spot.
// The scene uses an outer cosine of -2 for points.
fn local_lights(p: vec3f, n: vec3f, moving: bool) -> vec3f {
    var first = vec3f(0.);
    var second = vec3f(0.);
    var third = vec3f(0.);
    var fourth = vec3f(0.);
    var spot = vec3f(0.);
    let run = light_run(p, false);
    for (var i = 0u; i < run.y; i++) {
        let slot = light_slot(run.x + i, map_lights.local_grid.w);
        let sphere = map_lights.local_sphere[slot];
        let delta = sphere.xyz - p;
        let d2 = dot(delta, delta);
        let r2 = sphere.w * sphere.w;
        if sphere.w <= 0. || d2 >= r2 { continue; }
        let to_light = delta * inverseSqrt(max(.0001, d2));
        let color = map_lights.local_color[slot];
        let value = color.rgb * (1. - d2 / r2) * max(0., dot(n, to_light));
        if color.w < -1.5 {
            let strength = peak(value);
            if !moving {
                if strength > peak(first) { first = value; }
            } else if strength > peak(first) {
                fourth = third;
                third = second;
                second = first;
                first = value;
            } else if strength > peak(second) {
                fourth = third;
                third = second;
                second = value;
            } else if strength > peak(third) {
                fourth = third;
                third = value;
            } else if strength > peak(fourth) {
                fourth = value;
            }
        } else {
            let dir = map_lights.local_dir[slot];
            let cone = clamp((dot(-to_light, dir.xyz) - color.w) / max(dir.w - color.w, .0001), 0., 1.);
            if peak(value * cone) > peak(spot) { spot = value * cone; }
        }
    }
    return first + second + third + fourth + spot;
}

// A smoothed corner can give one triangle of a flat wall a large normal
// gradient. Project the interpolated vertex normals onto the facet instead.
// This interpolates their cosines continuously across coplanar triangles.
// Leave the interpolant unnormalized. On a round tower opposite tilts cancel
// at mid-face, but their projections still agree that the face is curved.
fn smooth_surface_weight(facet: vec3f, normal: vec3f) -> f32 {
    let alignment = abs(dot(facet, normal)) * inverseSqrt(max(dot(facet, facet), 1e-30));
    // Blend from full scenery shadows to moving casters alone over 6–12 degrees.
    return 1. - smoothstep(.98, .995, alignment);
}

fn dynamic_lights(position: vec3f, n: vec3f) -> vec3f {
    var light = vec3f(0.);
    let light_count = min(16u, u32(camera.fog_range_lights.z));
    for (var i = 0u; i < light_count; i++) {
        let source = camera.lights[2u*i];
        let delta = source.xyz - position;
        let d2 = dot(delta, delta);
        let r2 = source.w * source.w;
        if source.w > 0. && d2 >= r2 { continue; }
        let reach = select(1., 1. - d2 / max(r2, 1e-8), source.w > 0.);
        let incidence = max(0., dot(n, delta) * inverseSqrt(max(d2, .0001)));
        light += camera.lights[2u*i + 1u].rgb * incidence * reach;
    }
    return light;
}

// Far and near geometry have independent fog settings. The 2005 sky may
// start its distance ramp behind the eye or supply only a height ramp.
// The thicker of the two wins. Additive draws fade to black so they add
// no extra fog color to the destination.
fn scene_fog(color: vec3f, depth: f32, height: f32, additive: bool) -> vec3f {
    var range = map_lights.near_fog_range;
    var tint = map_lights.near_fog_color.rgb;
    if camera.effects.y > .5 {
        range = vec4f(camera.fog_range_lights.xy, 0., 0.);
        if range.y <= range.x { return color; }
        tint = camera.fog.rgb;
    } else if map_lights.near_fog_color.w < .5 {
        return color;
    }
    var factor = (depth - range.x) / max(.0001, range.y - range.x);
    if range.z > range.w {
        factor = max(factor, (range.z - height) / (range.z - range.w));
    }
    return mix(color, select(tint, vec3f(0.), additive), clamp(factor, 0., 1.));
}
