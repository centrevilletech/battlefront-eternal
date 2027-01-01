// A connected original billboard has one group on all its vertices. Zero
// in the table means an empty slot. The map may contain all 65536 groups.
@group(2) @binding(5) var<uniform> tree_groups: array<vec4f, 3>;

fn tree_selected(tag: vec4f) -> f32 {
    let word = pack4x8unorm(tag);
    if (word >> 16u) != 0x4354u { return 0.; }
    let id = vec4f(f32((word & 65535u) + 1u));
    return select(0., 1., any(tree_groups[0] == id)
        || any(tree_groups[1] == id) || any(tree_groups[2] == id));
}

// Keep the screen-space threshold identical in the two complementary draws.
fn tree_detail(pixel: vec2f, range: f32) -> bool {
    let detail = 1. - smoothstep(140., 220., range);
    let noise = fract(sin(dot(floor(pixel), vec2f(12.9898, 78.233))) * 43758.5453);
    return noise < detail;
}
