// Shared by the flat surfaces, contacts and underwater screen. One copy
// per eye, including the projection that produced a held reflection.
struct WaterDraw {
    reflected: mat4x4f,
    // Quality (0 Low, 1 High, 2 Ultra), valid mirror, underside, live phase
    // (2 where the near water is fogged as well, in a 2005 battle).
    flags: vec4f,
    // Main camera near/far, distant water start/end.
    span: vec4f,
    ground: vec4f,
    // Surface time, wave, previous wave, shore time.
    clocks: vec4f,
    // Normal, bump and mask blends, base surface height.
    phase: vec4f,
    // Cos/sin of view yaw, bump amplitude, active contact flag.
    distortion: vec4f,
    underwater: vec4f,
    // Underwater scattering RGB and the unscaled far camera range.
    scattering_far: vec4f,
    waders: array<vec4f, 8>,
}

fn water_view_depth(stored: f32, lens: vec2f) -> f32 {
    return lens.x * lens.y / max(lens.y - stored * (lens.y - lens.x), 1e-7);
}
