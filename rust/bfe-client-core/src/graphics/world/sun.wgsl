// Locations match the world geometry layout. Posed vertices are already
// in world space, including when the material still needs an alpha test.
struct Projection {
    matrix: mat4x4f,
    inverse: mat4x4f,
    // Half extents or radius with caster margin. W selects none, box or sphere.
    extent: vec4f,
}
@group(0) @binding(0) var<uniform> projection: Projection;
@group(1) @binding(0) var<uniform> material: array<vec4f, 6>;
@group(1) @binding(1) var filtering: sampler;
@group(1) @binding(2) var albedo: texture_2d<f32>;

@vertex
fn opaque(@location(0) position: vec3f) -> @builtin(position) vec4f {
    return projection.matrix * vec4f(position, 1.);
}

struct Caster {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) alpha: f32,
    @location(2) local: vec3f,
    @location(3) @interpolate(flat) mirrored: u32,
}
@vertex
fn vertex(@location(0) position: vec3f, @location(2) uv: vec2f, @location(3) tint: vec4f,
          @location(6) x: vec4f, @location(7) y: vec4f, @location(8) z: vec4f,
          @location(9) t: vec4f) -> Caster {
    let world = mat4x4f(x, y, z, t) * vec4f(position, 1.);
    var local = vec3f(0.);
    if projection.extent.w > 0. { local = (projection.inverse * world).xyz; }
    let mirrored = select(0u, 1u, dot(cross(x.xyz, y.xyz), z.xyz) < 0.);
    return Caster(projection.matrix * world, uv, tint.a, local, mirrored);
}
@fragment
fn fragment(v: Caster, @builtin(front_facing) ccw: bool) {
    let flags = material[0];
    let raster = material[5];
    if flags.z > 0. {
        // Faded solids carry view opacity in tint.a. Keep the caster mask
        // identical to the one before the camera or arrival fade began.
        let alpha = textureSample(albedo, filtering, v.uv).a * select(v.alpha, 1., raster.w < 0.);
        if alpha < flags.z { discard; }
    }
    let front = (ccw != (v.mirrored != 0u)) != (raster.y > .5);
    if raster.x < 2. && front != (raster.x == 0.) { discard; }
    let extent = projection.extent;
    if extent.w == 1. && any(abs(v.local) > extent.xyz) { discard; }
    if extent.w == 2. && dot(v.local, v.local) > extent.x * extent.x { discard; }
}
