// The game's std140 shader frame is expressed in aligned four-float slots.
// Its column-major projection uses OpenGL clip depth. Only Z changes for WebGPU.
struct Camera {
    projection: mat4x4f,
    view: mat4x4f,
    eye_time: vec4f,
    sun: vec4f,
    sunlight: vec4f,
    ambient: vec4f,
    top: vec4f,
    bottom: vec4f,
    character: vec4f,
    fog: vec4f,
    fade_resolution: vec4f,
    fog_range_lights: vec4f,
    lights: array<vec4f, 32>,
    previous_projection: mat4x4f,
    previous_view: mat4x4f,
    previous_eye: vec4f,
    // Raster offset in clip space and material mip bias.
    sample_offset: vec4f,
    // Soft intersections, distant pass, actor fade start and end.
    effects: vec4f,
}
@group(0) @binding(0) var<uniform> camera: Camera;
