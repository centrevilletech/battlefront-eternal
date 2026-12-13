// The SDK clears reconstructed forward depth to the bits of 1.0 before
// atomicMin. Flatten the padded dispatch, guarding the last workgroup.
@group(0) @binding(0) var<storage, read_write> depth: array<u32>;

@compute @workgroup_size(16, 16)
fn CS(@builtin(global_invocation_id) id: vec3u, @builtin(num_workgroups) groups: vec3u) {
    let index = id.y * groups.x * 16u + id.x;
    if index < arrayLength(&depth) {
        depth[index] = bitcast<u32>(1.0);
    }
}
