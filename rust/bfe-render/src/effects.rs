// The battle's effects, drawn in the near scene's transparent list; their
// simulation stays in the client. Each kind of item uses a catalog-owned
// program and the material's published raster state:
//
// - Particle batches: particles.js's (bolts and their glow, sparks, smoke,
//   the effects' particles worked out on the CPU) and effects-gpu.js's
//   analytic ones (particles placed in the vertex shader from their spawn
//   values and their effect's emitter). Each is one instanced draw of
//   quads. The client writes each shown batch's instances into `data` (a CPU
//   batch's all, an analytic batch's from the first that changed),
//   attribute by attribute as the batch keeps them (or interleaved, for one
//   that keeps them so: the Enhanced sniper's); here they are interleaved
//   and uploaded with one call into a vertex buffer of the batch's own,
//   which its vertex array reads. An analytic batch's owner
//   (GpuEffects: its tracks, and the frame's emitters, a row
//   an effect) is a texture of three's for the tracks and one of the
//   renderer's for the emitters, a row of which the client writes for each
//   effect playing.
// - Dynamic meshes (the Classic arc caster's lightning):
//   vertices and indices the client rebuilds every frame, uploaded as far as
//   they are used (three uploads its whole buffers), drawn in each of
//   three's passes for it (a double-sided transparent material: back faces,
//   then front), its material's values set as three sets them.
// - Models (the muzzle flashes, the effects' model particles: game.js
//   glowModel; the droidekas' shields): a registered
//   geometry drawn with a world matrix the client writes each frame (the
//   model-view matrix, and the normal matrix where the program reads one,
//   worked out here as three works them out), culled by its bounding sphere
//   as three culls it, in each of three's passes, with its material's
//   values. One model serves every object of the same geometry, programs,
//   texture and state.
//
// The client lists the frame's draws, each with
// the key three would have sorted it by in its transparent list; each is an
// item of the transparent pass's list (transparent.rs Source), drawn where
// three would have drawn it among everything else that blends.
mod particle_warm;
pub mod particle_order;
pub use particle_warm::SharedParticleDraws;

use crate::core::{bytes, Core, GlState, MultiDraw, Stats, Value, PASS_EFFECTS, PASS_VIEW, UNIT_MAP};
use crate::math::{self, Mat4};
use crate::transparent::{three_z, Item, Source, View};
use glow::HasContext;
use std::collections::HashMap;
use std::borrow::Cow;

// The texture units of the analytic batches' owners (tracks, emitters),
// and of the scene's depth (soft particles).
pub const UNIT_TRACKS: u32 = 4;
pub const UNIT_EMITTERS: u32 = 5;
pub const UNIT_SCENE_DEPTH: u32 = 6;

// The client's inputs a frame (f64, `input`): how many draws and owners, the
// soft particles' values, then the owners' entries, then the draws'.
pub const IN_DRAWS: usize = 0;
pub const IN_OWNERS: usize = 1;
pub const IN_SOFT: usize = 2; // softParticles, depthResolution (2), cameraRange (2), the depth's texture
/// A one-pixel viewport with no depth copy, as before the first scene draw.
pub const NO_SCENE_DEPTH: [f64; 6] = [0., 1., 1., 0.3, 20000., -1.];

// Both particle queues run before the first camera. An all-zero matrix would
// give a zero homogeneous divisor, even for a degenerate warm-up quad.
fn warm_frame() -> [f32; crate::shader::FRAME_FLOATS] {
    use crate::shader::FRAME_OFFSETS;
    let mut frame = [0.; crate::shader::FRAME_FLOATS];
    for matrix in [FRAME_OFFSETS[0], FRAME_OFFSETS[1]] {
        for diagonal in [0, 5, 10, 15] {
            frame[matrix + diagonal] = 1.;
        }
    }
    frame[FRAME_OFFSETS[18] + 1] = NO_SCENE_DEPTH[4] as f32; // fade end
    frame[FRAME_OFFSETS[19]..FRAME_OFFSETS[19] + 2].fill(1.); // resolution
    frame[FRAME_OFFSETS[20] + 1] = NO_SCENE_DEPTH[4] as f32; // fog end
    frame
}
pub const OWNER_AT: usize = 8;
pub const OWNER_STRIDE: usize = 4; // owner, rows, rows written, where in `data`
pub const MAX_OWNERS: usize = 8;
pub const DRAW_AT: usize = OWNER_AT + MAX_OWNERS * OWNER_STRIDE;
// A draw: its kind, then
//   a batch (KIND_BATCH): batch, instances, first written, where in `data`, capacity;
//   a mesh (KIND_MESH): mesh, vertices, indices, where in `data` (its
//   attributes, then its indices' bits, then its material values);
//   a model (KIND_MODEL): model, where its world matrix is in `matrices`,
//   where its material values are in `data`;
// then three's sort key for it (DRAW_KEY: group order, render order, the
// centre of its bounding sphere through its world matrix, its id).
pub const DRAW_KEY: usize = 6;
pub const DRAW_STRIDE: usize = 12;
pub const KIND_BATCH: usize = 0;
pub const KIND_MESH: usize = 1;
pub const KIND_MODEL: usize = 2;
// FountainJets.capture: a sorted copy of the color accumulated so far.
pub const KIND_COPY: usize = 3;
/// A batch drawn into a texture of its own, cleared first, at its place in
/// the transparent order (EnvironmentVolume.renderVolumes): batch, count,
/// where its data starts, the registered texture, and its size as
/// width * 65536 + height. The scene's framebuffer and viewport come back.
pub const KIND_INTO: usize = 4;
pub const MAX_DRAWS: usize = 512;
pub const INPUT_LEN: usize = DRAW_AT + MAX_DRAWS * DRAW_STRIDE;
// Floats of data a frame, to start with (the client asks for more).
pub const DATA_LEN: usize = 1 << 18;
// The models' world matrices a frame (f64, 16 each).
pub const MATRICES_LEN: usize = MAX_DRAWS * 16;
// Floats of an emitter row (three RGBA texels).
const EMITTER_FLOATS: usize = 12;

// The material values the batches' programs read from the frame (by name,
// as declared by the catalog): softParticles, depthResolution,
// cameraRange, then an owner's trackRows and emitterRows.
const NAMES: [&str; 5] = ["softParticles", "depthResolution", "cameraRange", "trackRows", "emitterRows"];

// Three's blending as setBlending makes it: enabled, equation rgb and
// alpha, source and destination factors rgb and alpha.
pub type Blend = [u32; 7];
#[path = "effects_settings.rs"]
mod settings;

struct FixedValue<L> {value:MaterialValue,location:Option<L>,cache:usize,data:Vec<f32>}

struct Batch<C: HasContext> {
    corner: u32,
    locations: Vec<u32>,
    first_instance: usize,
    program: usize,
    texture: Option<C::Texture>,
    blend: Blend,
    vao: C::VertexArray,
    vbo: C::Buffer,
    // EffectsPass publishes changed instance ranges only. Keep the complete
    // native buffer so recovery never asks the client to resend an old prefix.
    retained: Vec<f32>,
    // Instances the vertex buffer has room for.
    capacity: usize,
    fixed_instances: bool,
    bounded: bool,
    multiplier: usize,
    constants: Vec<FixedValue<C::UniformLocation>>,
    // The instance attributes' sizes (floats), as the client writes them
    // (none: a batch whose program finds its instances by their number).
    sizes: Vec<usize>,
    stride: usize,
    owner: Option<usize>,
    // Where the program keeps NAMES (its material values), if it reads them.
    slots: [Option<usize>; 5],
    // Plain first-person effects retain their own camera uniforms.
    camera_slots: [Option<C::UniformLocation>; 2],
    // Its own material values (batch_values), written after its instances,
    // and where its program keeps them.
    values: Vec<MaterialValue>,
    value_slots: Vec<Option<C::UniformLocation>>,
    value_cache: Vec<usize>,
    // Textures on units of their own (batch_sampler), and 3D ones
    // (batch_sampler_3d: the jetpack flame's noise).
    samplers: Vec<(u32, Option<C::Texture>)>,
    samplers_3d: Vec<(u32, Option<C::Texture>)>,
    // Indices an instance draws: the corner quad's 6, or its own base's.
    index_count: i32,
    // Its instances come interleaved already (batch_interleaved).
    interleaved: bool,
    // The side three draws it with (batch_side; 2 both, a particle's).
    side: u32,
    // Its depth test, function and write when not a particle's (tested
    // less-or-equal, not written): batch_depth.
    depth: Option<(bool, u32, bool)>,
}

// A cancelled scene load can drop its future while the fence is pending.
struct WarmFence<'a, C: HasContext>(&'a C, C::Fence);

impl<C: HasContext> Drop for WarmFence<'_, C> {
    fn drop(&mut self) {
        unsafe { self.0.delete_sync(self.1) };
    }
}

/// Refused optional graphics work can fall back to the ordinary draw path.
/// Losing the context or the storage backing a live batch cannot.
#[derive(Debug, PartialEq)]
pub enum WarmError {
    Unavailable(String),
    Device(String),
}

impl std::fmt::Display for WarmError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(reason) | Self::Device(reason) => out.write_str(reason),
        }
    }
}

impl From<String> for WarmError {
    fn from(message: String) -> Self { Self::Unavailable(message) }
}

impl From<&str> for WarmError {
    fn from(message: &str) -> Self { Self::Unavailable(message.to_owned()) }
}

impl From<WarmError> for String {
    fn from(error: WarmError) -> Self {
        match error {
            WarmError::Unavailable(message) | WarmError::Device(message) => message,
        }
    }
}

impl WarmError {
    fn batch(self, batch: u32, size: i32) -> Self {
        let describe = |reason| format!("particle batch {batch}, {size} bytes: {reason}");
        match self {
            Self::Unavailable(reason) => Self::Unavailable(describe(reason)),
            Self::Device(reason) => Self::Device(describe(reason)),
        }
    }
}

// Keep a later device failure even if an unrelated probe error arrived first.
// Never poll a lost context indefinitely.
fn particle_errors(mut next: impl FnMut() -> u32, before: bool) -> Result<(), WarmError> {
    let mut first = None;
    for _ in 0..16 {
        match next() {
            glow::NO_ERROR => return match first {
                Some(code) => Err(WarmError::Unavailable(format!("particle warm-up graphics error {code:#x}"))),
                None => Ok(()),
            },
            code @ (glow::CONTEXT_LOST | glow::OUT_OF_MEMORY) => {
                return Err(WarmError::Device(format!("particle setup graphics error {code:#x}")));
            }
            code if before => eprintln!("battle loading: earlier graphics error {code:#x} before particle setup"),
            code => { first.get_or_insert(code); }
        }
    }
    Err(WarmError::Device("graphics error queue did not clear during particle setup".into()))
}

/// A capability probe or a loading-screen draw can leave an unrelated error
/// on the window context. Separate it from the allocation we are about to check.
pub fn begin_particle_setup<C: HasContext>(gl: &C) -> Result<(), WarmError> {
    particle_errors(|| crate::driver::gl_error(gl), true)
}

pub fn check_warm_errors<C: HasContext>(gl: &C) -> Result<(), WarmError> {
    particle_errors(|| crate::driver::gl_error(gl), false)
}

/// Yield between nonblocking polls so the window can present during driver work.
pub async fn finish_warm_commands<C, F>(gl: &C, mut next_frame: impl FnMut() -> F) -> Result<(), WarmError>
where C: HasContext, F: std::future::Future<Output = ()>,
{
    begin_particle_setup(gl)?;
    let completion = unsafe { gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0) }.map(|f| WarmFence(gl, f));
    check_warm_errors(gl)?;
    let fence = completion?;
    unsafe { gl.flush() };
    check_warm_errors(gl)?;
    let waiting = std::time::Instant::now();
    loop {
        next_frame().await;
        begin_particle_setup(gl)?;
        let status = unsafe { gl.client_wait_sync(fence.1, 0, 0) };
        check_warm_errors(gl)?;
        match status {
            glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => break,
            glow::TIMEOUT_EXPIRED => {
                // An optional warm-up must never keep a battle at the loading
                // screen forever, even on a driver that never signals the fence.
                if waiting.elapsed() >= std::time::Duration::from_secs(10) {
                    return Err("particle warm-up fence did not signal in 10 seconds".into());
                }
                std::thread::yield_now();
            }
            _ => return Err(WarmError::Unavailable(format!("particle fence status {status:#x}"))),
        }
    }
    Ok(())
}

struct Owner<C: HasContext> {
    tracks: C::Texture,
    track_rows: f32,
    emitters: C::Texture,
    rows: usize,
}

// One of three's passes of a mesh: its program for the side drawn (0 front,
// 1 back, 2 both), a vertex array at that program's locations, and where
// the program keeps each of the mesh's material values.
struct MeshPass<C: HasContext> {
    program: usize,
    side: u32,
    vao: C::VertexArray,
    slots: Vec<Option<C::UniformLocation>>,
    cache: Vec<usize>,
    // modelMatrix, which three's own materials read under shadows (its
    // world position): the identity, a mesh's vertices being in the world.
    model: Option<C::UniformLocation>,
    model_cache: usize,
}

struct Mesh<C: HasContext> {
    passes: Vec<MeshPass<C>>,
    texture: Option<C::Texture>,
    blend: Blend,
    // Depth test, its function, depth write.
    depth: (bool, u32, bool),
    vbo: C::Buffer,
    ebo: C::Buffer,
    vertex_capacity: usize,
    index_capacity: usize,
    sizes: Vec<usize>,
    stride: usize,
    // The material values, in the order the client writes them.
    values: Vec<MaterialValue>,
    fixed_values: Option<Vec<f32>>,
    fixed_index: bool,
    bounded: bool,
    extra_buffers: Vec<C::Buffer>,
    indices: Vec<u32>,
}

// One of three's passes of a model: its program for the side drawn, the
// geometry (core.rs) at that program's locations, where the program keeps
// its model-view matrix and each of the model's material values.
struct ModelPass<C: HasContext> {
    profile: &'static str,
    program: usize,
    side: u32,
    geometry: usize,
    model_view: Option<C::UniformLocation>,
    normal: Option<C::UniformLocation>,
    slots: Vec<Option<C::UniformLocation>>,
    cache: Vec<usize>,
    // modelMatrix, which three's own materials read under shadows (its
    // world position): the model's world matrix, set per draw.
    model: Option<C::UniformLocation>,
}

struct Model<C: HasContext> {
    passes: Vec<ModelPass<C>>,
    texture: Option<C::Texture>,
    blend: Blend,
    depth: (bool, u32, bool),
    values: Vec<MaterialValue>,
    // Its geometry's bounding sphere (object space): centre, radius (below
    // 0: never culled, as three draws an object it does not cull).
    sphere: ([f64; 3], f64),
    // Textures on units of their own besides its map (model_sampler).
    samplers: Vec<(u32, Option<C::Texture>)>,
    input_samplers:Vec<(usize,u32)>,
    input_blend:Option<usize>,
    // Cells of its index (object space, in index order; model_cells): only those in view are drawn.
    cells: Vec<crate::static_depth::Cell>,
}

pub struct EffectsPass<C: HasContext> {
    quad: C::Buffer,
    quad_index: C::Buffer,
    batches: Vec<Batch<C>>,
    owners: Vec<Owner<C>>,
    meshes: Vec<Mesh<C>>,
    models: Vec<Model<C>>,
    // A celled model's visible index ranges this draw, and their GL form.
    ranges: Vec<(u32, u32)>,
    counts: Vec<i32>,
    offsets: Vec<i32>,
    // What the meshes' and models' programs hold of their material values
    // (by program and name).
    held: Vec<Vec<f32>>,
    value_ids: HashMap<(usize,String),usize>,
    pub input: Vec<f64>,
    pub data: Vec<f32>,
    pub matrices: Vec<f64>,
    pub clipped:u64,
    pub dropped_particle_rows: u32,
    pub particle_order: particle_order::Order,
    staging: Vec<f32>,
}

// add_batch's corner for a batch with a base of its own (batch_base).
pub const NO_CORNER: u32 = u32::MAX;

// The quad every batch draws (QUAD, QUAD_INDEX).
const QUAD:[f32;8]=crate::effect_resources::Descriptor::corner().0;
const QUAD_INDEX:[u16;6]=crate::effect_resources::Descriptor::corner().1;


// A draw's culling and winding as three's setMaterial makes them: side 0
// front (back faces culled), 1 back (three culls back faces with clockwise
// front faces), 2 both (no culling); an object whose world matrix mirrors
// winds the other way (three's frontFaceCW).
fn sides<C: HasContext>(gl: &C, state: &mut GlState<C>, stats: &mut Stats, side: u32, mirrored: bool) {
    state.cull(gl, stats, if side == 2 { 2 } else { 0 });
    state.front_face(gl, stats, if (side == 1) != mirrored { glow::CW } else { glow::CCW });
}

// A material value: its name, its size in floats and its form (0 a float
// or vector of that size, or a matrix of 9 or 16; 1 an array of floats; 2
// an int; 4 an array of vec4s), as the client names them ("name:size" or
// "name:size:form", comma-separated).
pub type MaterialValue = (Cow<'static,str>, usize, u32);

// The identity, as a mesh's modelMatrix (its vertices in the world).
const IDENTITY: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

fn material_values(values: &str) -> Vec<MaterialValue> {
    values.split(',').filter(|s| !s.is_empty()).filter_map(|s| {
        let mut parts = s.split(':');
        let name = parts.next()?.to_string();
        let size = parts.next()?.parse().ok()?;
        let form = parts.next().and_then(|f| f.parse().ok()).unwrap_or(0);
        Some((Cow::Owned(name), size, form))
    }).collect()
}

// Resolve uniform identity once in batch_values/mesh_pass/model_pass. The
// draw cache borrows names and preallocated payloads instead of cloning a
// String for every material value on every EffectsPass.drawFrame.
fn reserve_values(held:&mut Vec<Vec<f32>>,ids:&mut HashMap<(usize,String),usize>,program:usize,values:&[MaterialValue])->Vec<usize> {
    values.iter().map(|value| {
        // Names are resolved only here, at cold program admission. Numeric
        // slots share values between all materials using the same program.
        let id=*ids.entry((program,value.0.to_string())).or_insert_with(||{
            let id=held.len();held.push(Vec::with_capacity(value.1));id
        });
        let need=value.1.saturating_sub(held[id].len());held[id].reserve(need);id
    }).collect()
}

// A material value into a program, when it holds another (`held`, by
// program and name).
#[allow(clippy::too_many_arguments)]
fn set_value<C: HasContext>(gl: &C, stats: &mut Stats, held: &mut [Vec<f32>], cache: usize, value: &MaterialValue, location: Option<&C::UniformLocation>, values: &[f32], shared: bool) {
    if value.2==3{return;}
    let Some(location) = location else { return };
    let Some(held) = held.get_mut(cache) else { return };
    if !shared && held.as_slice() == values {
        return;
    }
    unsafe {
        match (value.2, values.len()) {
            (1, _) => gl.uniform_1_f32_slice(Some(location), values),
            (2, _) => gl.uniform_1_i32(Some(location), values[0] as i32),
            (4, _) => gl.uniform_4_f32_slice(Some(location), values),
            (_, 1) => gl.uniform_1_f32(Some(location), values[0]),
            (_, 2) => gl.uniform_2_f32(Some(location), values[0], values[1]),
            (_, 3) => gl.uniform_3_f32(Some(location), values[0], values[1], values[2]),
            (_, 4) => gl.uniform_4_f32(Some(location), values[0], values[1], values[2], values[3]),
            (_, 9) => gl.uniform_matrix_3_f32_slice(Some(location), false, values),
            (_, 16) => gl.uniform_matrix_4_f32_slice(Some(location), false, values),
            _ => return,
        }
    }
    held.clear();
    held.extend_from_slice(values);
    stats.gl_calls += 1;
}

fn blending<C: HasContext>(gl: &C, state: &mut GlState<C>, stats: &mut Stats, blend: &Blend) {
    state.blend(gl, stats, blend[0] != 0);
    if blend[0] != 0 {
        state.blend_equation(gl, stats, blend[1], blend[2]);
        state.blend_func(gl, stats, blend[3], blend[4], blend[5], blend[6]);
    }
}

use crate::effect_resources::interleave;

impl<C: HasContext> EffectsPass<C> {
    pub fn replace_texture(&mut self, old: C::Texture, new: C::Texture) {
        for owner in &mut self.owners { if owner.tracks == old { owner.tracks = new; } }
        for batch in &mut self.batches {
            if batch.texture == Some(old) { batch.texture = Some(new); }
            for (_, texture) in batch.samplers.iter_mut().chain(batch.samplers_3d.iter_mut()) { if *texture == Some(old) { *texture = Some(new); } }
        }
        for mesh in &mut self.meshes { if mesh.texture == Some(old) { mesh.texture = Some(new); } }
        for model in &mut self.models {
            if model.texture == Some(old) { model.texture = Some(new); }
            for (_, texture) in &mut model.samplers { if *texture == Some(old) { *texture = Some(new); } }
        }
    }

    // Cold diagnostics expose retained resource counts without walking draws.
    pub fn descriptor_programs(&self)->Vec<usize>{
        self.batches.iter().map(|b|b.program).chain(self.meshes.iter().flat_map(|m|m.passes.iter().map(|p|p.program))).chain(self.models.iter().flat_map(|m|m.passes.iter().map(|p|p.program))).collect()
    }
    pub fn resource_counts(&self)->[usize;4]{[self.owners.len(),self.batches.len(),self.meshes.len(),self.models.len()]}

    pub fn texture_bytes(&self) -> u64 { (3*crate::effect_layout::ANALYTIC_CAPACITY*16) as u64 }
    pub fn new<M: MultiDraw>(core: &mut Core<C, M>) -> EffectsPass<C> {
        let gl = &core.gl;
        let (quad, quad_index) = unsafe {
            let quad = core.hold_buffer(gl.create_buffer().unwrap());
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(quad));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes(&QUAD), glow::STATIC_DRAW);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            // The element-array binding belongs to the bound vertex array: with
            // another renderer's (or three's) left bound, binding and clearing
            // it here would take that geometry's index away, and its next draw
            // would fail for an empty element buffer. Bind none first.
            gl.bind_vertex_array(None);
            let index = core.hold_buffer(gl.create_buffer().unwrap());
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(index));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, bytes(&QUAD_INDEX), glow::STATIC_DRAW);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
            (quad, index)
        };
        EffectsPass {
            particle_order: particle_order::Order::default(),
            quad, quad_index, batches: vec![], owners: vec![], meshes: vec![], models: vec![], ranges: vec![], counts: vec![], offsets: vec![], held: vec![], value_ids: HashMap::new(),
            clipped:0,dropped_particle_rows:0,input: vec![0.0; INPUT_LEN], data: vec![0.0; DATA_LEN], matrices: vec![0.0; MATRICES_LEN], staging: Vec::with_capacity(1<<22),
        }
    }

    // Room for `floats` of data a frame.
    pub fn reserve(&mut self, floats: usize) {
        if floats > self.data.len() {
            self.data.resize(floats, 0.0);
        }
    }

    // An analytic batches' owner: three's texture of its tracks (rows of
    // them), and the renderer's of its emitters.
    pub fn add_owner<M: MultiDraw>(&mut self, core: &Core<C, M>, tracks: u32, track_rows: f32) -> u32 {
        let emitters = core.hold_texture(unsafe { core.gl.create_texture().unwrap() });
        // Both warm-up queues sample an emitter before the first live
        // publication. A zero-row publication leaves NULL storage undefined.
        static EMPTY: [u8; 3 * crate::effect_layout::ANALYTIC_CAPACITY * 16] =
            [0; 3 * crate::effect_layout::ANALYTIC_CAPACITY * 16];
        unsafe {
            let gl=&core.gl;gl.bind_texture(glow::TEXTURE_2D,Some(emitters));
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA32F as i32, 3,
                crate::effect_layout::ANALYTIC_CAPACITY as i32, 0, glow::RGBA, glow::FLOAT,
                glow::PixelUnpackData::Slice(Some(&EMPTY)));
            for name in [glow::TEXTURE_MIN_FILTER,glow::TEXTURE_MAG_FILTER] {gl.tex_parameter_i32(glow::TEXTURE_2D,name,glow::NEAREST as i32);}
            for name in [glow::TEXTURE_WRAP_S,glow::TEXTURE_WRAP_T] {gl.tex_parameter_i32(glow::TEXTURE_2D,name,glow::CLAMP_TO_EDGE as i32);}
            gl.bind_texture(glow::TEXTURE_2D,None);
        }
        self.owners.push(Owner { tracks: core.textures[tracks as usize], track_rows, emitters, rows: crate::effect_layout::ANALYTIC_CAPACITY });
        (self.owners.len() - 1) as u32
    }

    // A particle batch: its program, texture (none: -1) and blending; the
    // locations of its corner and of its instance attributes, with their
    // sizes (location, size pairs, in the order the client writes them); its
    // owner (an analytic batch's; none: -1).
    #[allow(clippy::too_many_arguments)]
    pub fn add_batch<M: MultiDraw>(&mut self, core: &Core<C, M>, program: u32, texture: i32, blend: &[u32], corner: u32, attributes: &[u32], owner: i32) -> u32 {
        let gl = &core.gl;
        let sizes: Vec<usize> = attributes.chunks(2).map(|a| a[1] as usize).collect();
        let stride: usize = sizes.iter().sum();
        let (vao, vbo) = unsafe {
            let vao = core.hold_vertex_array(gl.create_vertex_array().unwrap());
            gl.bind_vertex_array(Some(vao));
            // The corner quad (none: a base of its own follows, batch_base).
            if corner != NO_CORNER {
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.quad));
                gl.enable_vertex_attrib_array(corner);
                gl.vertex_attrib_pointer_f32(corner, 2, glow::FLOAT, false, 0, 0);
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.quad_index));
            }
            let vbo = core.hold_buffer(gl.create_buffer().unwrap());
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let mut offset = 0;
            for a in attributes.chunks(2) {
                gl.enable_vertex_attrib_array(a[0]);
                gl.vertex_attrib_pointer_f32(a[0], a[1] as i32, glow::FLOAT, false, (stride * 4) as i32, (offset * 4) as i32);
                gl.vertex_attrib_divisor(a[0], 1);
                offset += a[1] as usize;
            }
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            (vao, vbo)
        };
        let p = &core.programs[program as usize];
        p.material_owners.set(p.material_owners.get() | 1);
        let slots = NAMES.map(|name| p.uniforms.iter().position(|(n, _, _)| n == name));
        let mut b = [0u32; 7];
        b.copy_from_slice(&blend[..7]);
        self.batches.push(Batch {
            corner,
            locations: attributes.chunks_exact(2).map(|a| a[0]).collect(),
            first_instance: 0,
            program: program as usize, texture: if texture < 0 { None } else { core.textures.get(texture as usize).copied() }, blend: b,
            vao, vbo, retained:vec![], capacity: 0, fixed_instances:false,bounded:false,multiplier:1,constants:vec![],sizes, stride, owner: if owner < 0 { None } else { Some(owner as usize) }, slots,
            camera_slots: ["projectionMatrix", "modelViewMatrix"].map(|name| p.uniforms.iter().find(|u| u.0 == name).and_then(|u| u.1.clone())),
            values: vec![], value_slots: vec![], value_cache: vec![], samplers: vec![], samplers_3d: vec![], index_count: 6, interleaved: false, side: 2, depth: None,
        });
        // Its samplers besides the map on their units.
        unsafe {
            gl.use_program(Some(p.program));
            for (name, unit) in [("tracks", UNIT_TRACKS), ("emitters", UNIT_EMITTERS), ("sceneDepth", UNIT_SCENE_DEPTH)] {
                if let Some(l) = gl.get_uniform_location(p.program, name) {
                    gl.uniform_1_i32(Some(&l), unit as i32);
                }
            }
            gl.use_program(None);
        }
        (self.batches.len() - 1) as u32
    }

    // effect_batch reserves GPU and interleave capacity while loading. A
    // frame may change the active prefix, never the admitted capacity.
    pub fn reserve_batch<M:MultiDraw>(&mut self,core:&Core<C,M>,id:u32,capacity:usize) {
        let Some(b)=self.batches.get_mut(id as usize) else {return};
        let count=if capacity==0&&b.stride==0{crate::effect_resources::MAX_PARTICLES}else{crate::effect_resources::Descriptor::count(capacity)};
        unsafe {core.gl.bind_buffer(glow::ARRAY_BUFFER,Some(b.vbo));core.gl.buffer_data_size(glow::ARRAY_BUFFER,(count*b.stride*4) as i32,glow::DYNAMIC_DRAW);core.gl.bind_buffer(glow::ARRAY_BUFFER,None);}
        b.capacity=count;b.bounded=true;b.retained.resize(count*b.stride,0.);
        self.staging.reserve(count.saturating_mul(b.stride).saturating_sub(self.staging.len()));
    }

    // Recovery replays registration ids before restoring their changed-range
    // buffers. Fixed fountain seeds already belong to the resource journal.
    pub fn restore_instances<M:MultiDraw>(&mut self,core:&mut Core<C,M>,old:&mut Self) {
        self.particle_order = std::mem::take(&mut old.particle_order);
        for (id,previous) in old.batches.iter_mut().enumerate() {
            let Some(batch)=self.batches.get_mut(id) else {continue};
            if batch.fixed_instances || previous.retained.is_empty() || batch.stride!=previous.stride {continue;}
            batch.retained=std::mem::take(&mut previous.retained);batch.capacity=previous.capacity;
            unsafe {core.gl.bind_buffer(glow::ARRAY_BUFFER,Some(batch.vbo));core.gl.buffer_data_u8_slice(glow::ARRAY_BUFFER,bytes(&batch.retained),glow::DYNAMIC_DRAW);}
        }
        unsafe {core.gl.bind_buffer(glow::ARRAY_BUFFER,None);}
        core.state.reset();
    }

    // FountainJets' seeds and rope numbers are immutable resources. Their
    // only count input is the visible fountain count; no seed upload or native
    // allocation occurs when a different set of fountains enters the view.
    pub fn batch_fixed<M:MultiDraw>(&mut self,core:&Core<C,M>,id:u32,data:&[f32],per:usize){
        let Some(b)=self.batches.get_mut(id as usize)else{return};b.fixed_instances=true;b.multiplier=per;
        if !data.is_empty(){unsafe{core.gl.bind_buffer(glow::ARRAY_BUFFER,Some(b.vbo));core.gl.buffer_data_u8_slice(glow::ARRAY_BUFFER,bytes(data),glow::STATIC_DRAW);core.gl.bind_buffer(glow::ARRAY_BUFFER,None);}}
    }
    pub fn batch_constants<M:MultiDraw>(&mut self,core:&Core<C,M>,id:u32,values:&[(&str,&[f32])]){
        let Some(b)=self.batches.get_mut(id as usize)else{return};let p=core.programs[b.program].program;
        for (name,data) in values{let value=(Cow::Owned((*name).into()),data.len(),0);let cache=reserve_values(&mut self.held,&mut self.value_ids,b.program,std::slice::from_ref(&value))[0];
            b.constants.push(FixedValue{value,cache,location:unsafe{core.gl.get_uniform_location(p,name)},data:data.to_vec()});}
    }
    pub fn batch_fixed_inputs(&self,id:u32)->bool{self.batches.get(id as usize).is_some_and(|b|b.fixed_instances)}
    pub fn batch_multiplier(&self,id:u32)->u32{self.batches.get(id as usize).map_or(1,|b|b.multiplier as u32)}

    // A batch's base, for one drawn without the corner quad: its vertex
    // attributes (location, size pairs) and their data (attribute after
    // attribute, `vertices` each), and its indices (16 bits).
    pub fn batch_base<M: MultiDraw>(&mut self, core: &Core<C, M>, batch: u32, attributes: &[u32], vertices: u32, data: &[f32], index: &[u16]) {
        let Some(b) = self.batches.get_mut(batch as usize) else { return };
        let gl = &core.gl;
        let sizes: Vec<usize> = attributes.chunks(2).map(|a| a[1] as usize).collect();
        let stride: usize = sizes.iter().sum();
        let mut interleaved = vec![];
        interleave(&mut interleaved, data, 0, vertices as usize, vertices as usize, &sizes, stride);
        unsafe {
            gl.bind_vertex_array(Some(b.vao));
            let vbo = core.hold_buffer(gl.create_buffer().unwrap());
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes(&interleaved), glow::STATIC_DRAW);
            let mut offset = 0;
            for a in attributes.chunks(2) {
                gl.enable_vertex_attrib_array(a[0]);
                gl.vertex_attrib_pointer_f32(a[0], a[1] as i32, glow::FLOAT, false, (stride * 4) as i32, (offset * 4) as i32);
                offset += a[1] as usize;
            }
            let ebo = core.hold_buffer(gl.create_buffer().unwrap());
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, bytes(index), glow::STATIC_DRAW);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
        b.index_count = index.len() as i32;
    }

    /// Native admission knows the retained particle capacity before play.
    /// Allocate its VBO and shared interleave scratch here so a first burst
    /// does not resize either store from a displayed frame.
    pub fn prepare_batch<M: MultiDraw>(&mut self, core: &Core<C, M>, batch: u32, capacity: usize) -> Result<(), WarmError> {
        let b = self.batches.get_mut(batch as usize).ok_or("unknown particle batch")?;
        if capacity <= b.capacity { return Ok(()); }
        let floats = capacity.checked_mul(b.stride).ok_or("particle batch too large")?;
        let size = floats.checked_mul(4).and_then(|n| i32::try_from(n).ok()).ok_or("particle buffer too large")?;
        for storage in [&mut b.retained, &mut self.staging] {
            if floats > storage.len() {
                storage.try_reserve_exact(floats - storage.len())
                    .map_err(|_| format!("no room for {size} bytes of particle data"))?;
                storage.resize(floats, 0.);
            }
        }
        let gl = &core.gl;
        begin_particle_setup(gl)?;
        let result = unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(b.vbo));
            let allocated = check_warm_errors(gl).and_then(|()| {
                gl.buffer_data_size(glow::ARRAY_BUFFER, size, glow::DYNAMIC_DRAW);
                check_warm_errors(gl)
            });
            // The shared queue draws one instance before the window's first
            // upload. Storage allocated with NULL has no defined contents.
            if allocated.is_ok() && b.stride != 0 {
                b.retained[..b.stride].fill(0.);
                gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, bytes(&b.retained[..b.stride]));
            }
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            allocated.and_then(|()| check_warm_errors(gl))
        };
        result.map_err(|error| error.batch(batch, size))?;
        b.capacity = capacity;
        Ok(())
    }

    /// Exercise each prepared vertex layout and material on the battle target.
    /// The loading screen owns the context between batches and while the driver
    /// completes the last draw. A failed warm-up leaves normal buffer growth enabled.
    pub async fn warm_particle_batches<M, I, F>(
        &mut self,
        core: &mut Core<C, M>,
        target: C::Framebuffer,
        batches: I,
        mut next_frame: impl FnMut() -> F,
    ) -> Result<(), WarmError>
    where
        M: MultiDraw,
        I: Iterator<Item = (u32, usize)> + Clone,
        F: std::future::Future<Output = ()>,
    {
        if batches.clone().next().is_none() {
            return Ok(());
        }
        for (index, (handle, at)) in batches.clone().enumerate() {
            next_frame().await;
            core.state.reset();
            begin_particle_setup(&core.gl)?;
            let stats = core.stats;
            // There has been no upload_frame yet. BfeFrame is the only block
            // in an Effect program. The shell may change its indexed binding
            // between *any* two batches, even when this is the first battle.
            if index == 0 {
                core.frame.copy_from_slice(&warm_frame());
                core.upload_frame_block(crate::core::VIEW_NEAR);
            } else {
                core.bind_frame(crate::core::VIEW_NEAR);
            }
            // In particular, never submit a draw after a failed buffer upload.
            check_warm_errors(&core.gl)?;
            let mut viewport = [0; 4];
            let (previous, scissor) = unsafe {
                core.gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
                let previous = core.gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
                let scissor = core.gl.is_enabled(glow::SCISSOR_TEST);
                core.gl.disable(glow::SCISSOR_TEST);
                core.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target));
                core.gl.viewport(0, 0, 1, 1);
                (previous, scissor)
            };
            let i = handle as usize;
            let capacity = self.batches[i].capacity;
            let saved: [f64; 6] = self.input[IN_SOFT..OWNER_AT].try_into().unwrap();
            self.input[IN_SOFT..OWNER_AT].copy_from_slice(&NO_SCENE_DEPTH);
            self.bind_batch(core, i);
            self.draw_batch(core, [i, 1, 0, at, capacity]);
            self.input[IN_SOFT..OWNER_AT].copy_from_slice(&saved);
            unsafe {
                core.gl.bind_vertex_array(None);
                core.gl.bind_buffer(glow::ARRAY_BUFFER, None);
                if scissor { core.gl.enable(glow::SCISSOR_TEST); }
                core.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, previous);
                core.gl.viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
            }
            core.state.reset();
            core.stats = stats;
            check_warm_errors(&core.gl)?;
        }
        finish_warm_commands(&core.gl, next_frame).await?;
        for (handle, _) in batches {
            self.batches[handle as usize].bounded = true;
        }
        Ok(())
    }
    /// Native admission seals the emitter texture's fixed maximum too. The
    /// normal uploader owns its format and sampler state; replaying a cold
    /// zero-write publication avoids a separate native texture algorithm.
    pub fn prepare_owner<M:MultiDraw>(&mut self,core:&mut Core<C,M>,owner:u32,rows:usize){
        let count=self.input[IN_OWNERS];let saved:[f64;OWNER_STRIDE]=self.input[OWNER_AT..OWNER_AT+OWNER_STRIDE].try_into().unwrap();
        self.input[IN_OWNERS]=1.;self.input[OWNER_AT..OWNER_AT+OWNER_STRIDE].copy_from_slice(&[owner as f64,rows as f64,0.,0.]);
        self.upload_owners(core);self.input[IN_OWNERS]=count;self.input[OWNER_AT..OWNER_AT+OWNER_STRIDE].copy_from_slice(&saved);
    }
    // A batch whose instances the client writes interleaved, as it keeps them
    // (one buffer of all its attributes, in add_batch's order).
    pub fn batch_interleaved(&mut self, batch: u32) {
        if let Some(b) = self.batches.get_mut(batch as usize) {
            b.interleaved = true;
        }
    }

    // The side a batch is drawn with, for one three draws single-sided (0
    // front, 1 back; a particle's is 2, both).
    pub fn batch_side(&mut self, batch: u32, side: u32) {
        if let Some(b) = self.batches.get_mut(batch as usize) {
            b.side = side;
        }
    }

    // A batch's depth state when it isn't a particle's: flags (1 test, 2
    // write) and function (the steam's volumes: neither tested nor written).
    pub fn batch_depth(&mut self, batch: u32, flags: u32, func: u32) {
        if let Some(b) = self.batches.get_mut(batch as usize) {
            b.depth = Some((flags & 1 != 0, func, flags & 2 != 0));
        }
    }

    // The shared frame values for a batch drawn outside the transparent sort
    // (a view-space or captured target): its program, then the camera matrices
    // in the slots the batch's own material declares.
    fn bind_batch<M: MultiDraw>(&mut self, core: &mut Core<C, M>, batch: usize) {
        self.common(core);
        if let Some(b) = self.batches.get(batch) {
            let p = &core.programs[b.program];
            core.state.use_program(&core.gl, &mut core.stats, p.program);
            for (i, location) in b.camera_slots.iter().enumerate() {
                if let Some(location) = location {
                    let offset = crate::shader::FRAME_OFFSETS[i];
                    unsafe { core.gl.uniform_matrix_4_f32_slice(Some(location), false, &core.frame[offset..offset + 16]); }
                    core.stats.gl_calls += 1;
                }
            }
        }
    }

    // A batch drawn into a texture of its own rather than the scene (the
    // steam's volumes, into their half-size target, cleared first): its
    // `count` instances and its values as the client wrote them from `at` of
    // the data, `capacity` the batch's room, `depth` the scene's depth
    // (registered texture, -1 none), the frame's soft values as the client
    // wrote them. Leaves the renderer's framebuffer over that texture bound
    // and the viewport its size: the client has three bind its own again.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_into<M: MultiDraw>(&mut self, core: &mut Core<C, M>, batch: usize, target: u32, width: i32, height: i32, count: usize, at: usize, capacity: usize) {
        let Ok(fb) = core.framebuffer(Some(target), None) else { return };
        core.bind_framebuffer(glow::FRAMEBUFFER, Some(fb));
        unsafe {
            core.gl.viewport(0, 0, width, height);
            core.gl.clear_color(0.0, 0.0, 0.0, 0.0);
            core.state.color_mask(&core.gl, &mut core.stats, [true; 4]);
            core.gl.clear(glow::COLOR_BUFFER_BIT);
        }
        core.stats.gl_calls += 3;
        self.bind_batch(core, batch);
        let before = core.stats.pass_draws[PASS_EFFECTS];
        self.draw_batch(core, [batch, count, 0, at, capacity]);
        core.stats.pass_draws[PASS_VIEW] += core.stats.pass_draws[PASS_EFFECTS] - before;
        core.stats.pass_draws[PASS_EFFECTS] = before;
    }

    // ArcLightning.viewBatch: an owned instanced draw at its sorted view
    // position. Soft intersections are disabled by this material in the client.
    pub fn draw_view_batch<M: MultiDraw>(&mut self, core: &mut Core<C, M>, batch: usize, count: usize, at: usize, capacity: usize) {
        let soft = self.input[IN_SOFT];
        self.input[IN_SOFT] = 0.0;
        self.bind_batch(core, batch);
        let before = core.stats.pass_draws[PASS_EFFECTS];
        self.draw_batch(core, [batch, count, 0, at, capacity]);
        core.stats.pass_draws[PASS_VIEW] += core.stats.pass_draws[PASS_EFFECTS] - before;
        core.stats.pass_draws[PASS_EFFECTS] = before;
        self.input[IN_SOFT] = soft;
    }

    // ViewPass's glow model has the same retained descriptor as a world glow,
    // with its own Plain catalog program and camera. Only live arrays differ.
    pub fn draw_view_model<M:MultiDraw>(&mut self,core:&mut Core<C,M>,camera:&crate::core::Camera,model:usize,matrix_at:usize,values_at:usize){
        let view=View{camera:crate::core::Camera{view:camera.view,frustum:camera.frustum,light_count:camera.light_count},view_projection:[0.;16]};
        let before=core.stats.pass_draws[PASS_EFFECTS];self.draw_model(core,&view,[model,matrix_at,values_at,0,0]);core.stats.pass_draws[PASS_VIEW]+=core.stats.pass_draws[PASS_EFFECTS]-before;core.stats.pass_draws[PASS_EFFECTS]=before;
    }

    // A batch's own material values ("name:size" or "name:size:form",
    // comma-separated: form 2 an int), which the client writes after its
    // instances each frame.
    pub fn batch_values<M: MultiDraw>(&mut self, core: &Core<C, M>, batch: u32, values: &str) {
        let Some(b) = self.batches.get_mut(batch as usize) else { return };
        let p = core.programs[b.program].program;
        b.values = material_values(values);
        b.value_cache=reserve_values(&mut self.held,&mut self.value_ids,b.program,&b.values);
        b.value_slots = b.values.iter().map(|v| unsafe { core.gl.get_uniform_location(p, &v.0) }).collect();
    }

    // A texture a batch's program samples by `name`, on `unit` (its sampler
    // set there; every batch of the program has it there).
    pub fn batch_sampler<M: MultiDraw>(&mut self, core: &Core<C, M>, batch: u32, name: &str, unit: u32, texture: i32) {
        let Some(b) = self.batches.get_mut(batch as usize) else { return };
        let gl = &core.gl;
        let p = core.programs[b.program].program;
        unsafe {
            if let Some(l) = gl.get_uniform_location(p, name) {
                gl.use_program(Some(p));
                gl.uniform_1_i32(Some(&l), unit as i32);
                gl.use_program(None);
            }
        }
        let t = if texture < 0 { None } else { core.textures.get(texture as usize).copied() };
        match b.samplers.iter_mut().find(|(u, _)| *u == unit) {
            Some(entry) => entry.1 = t,
            None => b.samplers.push((unit, t)),
        }
    }

    // A 3D texture a batch's program samples by `name`, on `unit`: as
    // batch_sampler, bound as a 3D texture.
    pub fn batch_sampler_3d<M: MultiDraw>(&mut self, core: &Core<C, M>, batch: u32, name: &str, unit: u32, texture: i32) {
        let Some(b) = self.batches.get_mut(batch as usize) else { return };
        let gl = &core.gl;
        let p = core.programs[b.program].program;
        unsafe {
            if let Some(l) = gl.get_uniform_location(p, name) {
                gl.use_program(Some(p));
                gl.uniform_1_i32(Some(&l), unit as i32);
                gl.use_program(None);
            }
        }
        let t = if texture < 0 { None } else { core.textures.get(texture as usize).copied() };
        match b.samplers_3d.iter_mut().find(|(u, _)| *u == unit) {
            Some(entry) => entry.1 = t,
            None => b.samplers_3d.push((unit, t)),
        }
    }

    // A batch's texture again (three made it anew).
    pub fn batch_texture<M: MultiDraw>(&mut self, core: &Core<C, M>, batch: u32, texture: i32) {
        if let Some(b) = self.batches.get_mut(batch as usize) {
            b.texture = if texture < 0 { None } else { core.textures.get(texture as usize).copied() };
        }
    }

    // A dynamic mesh: its texture (-1 none), blending, depth (flags: 1 test,
    // 2 write; and its function), its vertex attributes' sizes and its
    // material values (name:size, comma-separated), both in the order the
    // page writes them. Its passes follow (mesh_pass).
    #[allow(clippy::too_many_arguments)]
    pub fn add_mesh<M: MultiDraw>(&mut self, core: &Core<C, M>, texture: i32, blend: &[u32], depth_flags: u32, depth_func: u32, sizes: &[u32], values: &str) -> u32 {
        let gl = &core.gl;
        let (vbo, ebo) = unsafe { (core.hold_buffer(gl.create_buffer().unwrap()), core.hold_buffer(gl.create_buffer().unwrap())) };
        let mut b = [0u32; 7];
        b.copy_from_slice(&blend[..7]);
        let sizes: Vec<usize> = sizes.iter().map(|&s| s as usize).collect();
        let values = material_values(values);
        self.meshes.push(Mesh {
            passes: vec![], texture: if texture < 0 { None } else { core.textures.get(texture as usize).copied() }, blend: b,
            depth: (depth_flags & 1 != 0, depth_func, depth_flags & 2 != 0), vbo, ebo, vertex_capacity: 0, index_capacity: 0,
            stride: sizes.iter().sum(), sizes, values, fixed_values:None,fixed_index:false,bounded:false,extra_buffers:vec![],indices:Vec::with_capacity(4096),
        });
        (self.meshes.len() - 1) as u32
    }

    // effect_mesh reserves live stream storage and installs its native fixed
    // topology/defaults. DeathTrace's line coordinates never cross a frame.
    pub fn reserve_mesh<M:MultiDraw>(&mut self,core:&Core<C,M>,id:u32,vertices:usize,indices:usize,constants:Option<Vec<f32>>,fixed_index:bool){
        let Some(m)=self.meshes.get_mut(id as usize)else{return};
        m.vertex_capacity=vertices.min(1<<20);m.index_capacity=indices.min(1<<22);m.fixed_values=constants;m.fixed_index=fixed_index;m.bounded=true;m.indices.reserve(m.index_capacity.saturating_sub(m.indices.len()));
        unsafe{let gl=&core.gl;gl.bind_buffer(glow::ARRAY_BUFFER,Some(m.vbo));gl.buffer_data_size(glow::ARRAY_BUFFER,(m.vertex_capacity*m.stride*4) as i32,glow::DYNAMIC_DRAW);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER,Some(m.ebo));
            if fixed_index{gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER,bytes(&[0u32,2,1,1,2,3]),glow::STATIC_DRAW);}else{gl.buffer_data_size(glow::ELEMENT_ARRAY_BUFFER,(m.index_capacity*4) as i32,glow::DYNAMIC_DRAW);}
            gl.bind_buffer(glow::ARRAY_BUFFER,None);gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER,None);}
        self.staging.reserve(vertices.saturating_mul(m.stride).saturating_sub(self.staging.len()));
    }
    pub fn mesh_ring_topology<M:MultiDraw>(&mut self,core:&Core<C,M>,id:u32){
        let Some(m)=self.meshes.get_mut(id as usize)else{return};let index=crate::effect_resources::ring_topology(m.vertex_capacity/4);
        m.fixed_index=true;unsafe{core.gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER,Some(m.ebo));core.gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER,bytes(&index),glow::STATIC_DRAW);core.gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER,None);}
    }
    pub fn mesh_trace_line<M:MultiDraw>(&mut self,core:&Core<C,M>,id:u32,location:u32){
        let Some(m)=self.meshes.get_mut(id as usize)else{return};
        unsafe{let gl=&core.gl;let buffer=core.hold_buffer(gl.create_buffer().unwrap());m.extra_buffers.push(buffer);gl.bind_buffer(glow::ARRAY_BUFFER,Some(buffer));gl.buffer_data_u8_slice(glow::ARRAY_BUFFER,bytes(&[0f32,-1.,0.,1.,1.,-1.,1.,1.]),glow::STATIC_DRAW);
            for pass in &m.passes{gl.bind_vertex_array(Some(pass.vao));gl.enable_vertex_attrib_array(location);gl.vertex_attrib_pointer_f32(location,2,glow::FLOAT,false,0,0);}
            gl.bind_vertex_array(None);gl.bind_buffer(glow::ARRAY_BUFFER,None);
        }
    }

    // A mesh's texture again (its material changed, or three made it anew).
    pub fn mesh_texture<M: MultiDraw>(&mut self, core: &Core<C, M>, mesh: u32, texture: i32) {
        if let Some(m) = self.meshes.get_mut(mesh as usize) {
            m.texture = if texture < 0 { None } else { core.textures.get(texture as usize).copied() };
        }
    }

    // One of three's passes of a mesh, in drawing order: the program for its
    // side, and the locations that program reads the mesh's attributes at
    // (in add_mesh's order).
    pub fn mesh_pass<M: MultiDraw>(&mut self, core: &Core<C, M>, mesh: u32, program: u32, side: u32, locations: &[u32]) -> u32 {
        let gl = &core.gl;
        let m = &mut self.meshes[mesh as usize];
        core.programs[program as usize].material_owners.set(core.programs[program as usize].material_owners.get() | 1);
        let p = core.programs[program as usize].program;
        let vao = unsafe {
            let vao = core.hold_vertex_array(gl.create_vertex_array().unwrap());
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(m.vbo));
            let mut offset = 0;
            for (k, &size) in m.sizes.iter().enumerate() {
                if let Some(&l) = locations.get(k) {
                    gl.enable_vertex_attrib_array(l);
                    gl.vertex_attrib_pointer_f32(l, size as i32, glow::FLOAT, false, (m.stride * 4) as i32, (offset * 4) as i32);
                }
                offset += size;
            }
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(m.ebo));
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            vao
        };
        let cache=reserve_values(&mut self.held,&mut self.value_ids,program as usize,&m.values);
        let model_cache=reserve_values(&mut self.held,&mut self.value_ids,program as usize,&[(Cow::Borrowed("modelMatrix"),16,0)])[0];
        let slots = m.values.iter().map(|v| unsafe { gl.get_uniform_location(p, &v.0) }).collect();
        let model = unsafe { gl.get_uniform_location(p, "modelMatrix") };
        m.passes.push(MeshPass { program: program as usize, side, vao, slots, model, cache, model_cache });
        (m.passes.len() - 1) as u32
    }

    // A model: its texture (-1 none), blending, depth (flags: 1 test, 2
    // write; and its function), its material values (name:size,
    // comma-separated, in the order the client writes them) and its geometry's
    // bounding sphere (centre, radius). Its passes follow (model_pass).
    #[allow(clippy::too_many_arguments)]
    pub fn add_model<M: MultiDraw>(&mut self, core: &Core<C, M>, texture: i32, blend: &[u32], depth_flags: u32, depth_func: u32, values: &str, sphere: &[f64]) -> u32 {
        let mut b = [0u32; 7];
        b.copy_from_slice(&blend[..7]);
        let values = material_values(values);
        self.models.push(Model {
            passes: vec![], texture: if texture < 0 { None } else { core.textures.get(texture as usize).copied() }, blend: b,
            depth: (depth_flags & 1 != 0, depth_func, depth_flags & 2 != 0), values, sphere: ([sphere[0], sphere[1], sphere[2]], sphere[3]),
            samplers: vec![],input_samplers:vec![],input_blend:None,cells:vec![],
        });
        (self.models.len() - 1) as u32
    }

    // A large model's cells (its index already ordered by them: static_depth::cells_of).
    pub fn model_cells(&mut self, model: u32, cells: Vec<crate::static_depth::Cell>) {
        if let Some(m) = self.models.get_mut(model as usize) { m.cells = cells; }
    }

    // A model's texture again (three made it anew).
    pub fn model_texture<M: MultiDraw>(&mut self, core: &Core<C, M>, model: u32, texture: i32) {
        if let Some(m) = self.models.get_mut(model as usize) {
            m.texture = if texture < 0 { None } else { core.textures.get(texture as usize).copied() };
        }
    }

    // One of three's passes of a model, in drawing order: the program for its
    // side, and the geometry registered for that program (core.rs).
    pub fn model_pass<M: MultiDraw>(&mut self, core: &Core<C, M>, model: u32, program: u32, side: u32, geometry: u32) -> u32 {
        let gl = &core.gl;
        let m = &mut self.models[model as usize];
        core.programs[program as usize].material_owners.set(core.programs[program as usize].material_owners.get() | 1);
        let p = core.programs[program as usize].program;
        let (model_view, normal, model, slots) = unsafe {
            (gl.get_uniform_location(p, "modelViewMatrix"), gl.get_uniform_location(p, "normalMatrix"), gl.get_uniform_location(p, "modelMatrix"),
                m.values.iter().map(|v| gl.get_uniform_location(p, &v.0)).collect())
        };
        // The scene's depth (common) on its unit, for a program that reads it.
        unsafe {
            if let Some(l) = gl.get_uniform_location(p, "sceneDepth") {
                gl.use_program(Some(p));
                gl.uniform_1_i32(Some(&l), UNIT_SCENE_DEPTH as i32);
                gl.use_program(None);
            }
        }
        let cache=reserve_values(&mut self.held,&mut self.value_ids,program as usize,&m.values);
        let profile = core.owned_programs.iter().find(|(_, id)| *id == program)
            .and_then(|(key, _)| crate::programs::spec(key).ok()).map_or("effect model", |s| s.key);
        m.passes.push(ModelPass { profile, program: program as usize, side, geometry: geometry as usize, model_view, normal, slots, model, cache });
        (m.passes.len() - 1) as u32
    }

    // A texture a model's programs sample by `name` besides its map, on
    // `unit` (their sampler set there), after its passes; again when three
    // made it anew.
    pub fn model_sampler<M: MultiDraw>(&mut self, core: &Core<C, M>, model: u32, name: &str, unit: u32, texture: i32) {
        let Some(m) = self.models.get_mut(model as usize) else { return };
        let gl = &core.gl;
        for pass in &m.passes {
            let p = core.programs[pass.program].program;
            unsafe {
                if let Some(l) = gl.get_uniform_location(p, name) {
                    gl.use_program(Some(p));
                    gl.uniform_1_i32(Some(&l), unit as i32);
                    gl.use_program(None);
                }
            }
        }
        let t = if texture < 0 { None } else { core.textures.get(texture as usize).copied() };
        match m.samplers.iter_mut().find(|(u, _)| *u == unit) {
            Some(entry) => entry.1 = t,
            None => m.samplers.push((unit, t)),
        }
    }

    // Native water samplers are numeric live inputs. Fixed shader sampler
    // units are admitted once; animation swaps only a logical sample id.
    pub fn basin_constants<M:MultiDraw>(&self,core:&Core<C,M>,program:u32){unsafe{let gl=&core.gl;let p=core.programs[program as usize].program;gl.use_program(Some(p));
        gl.uniform_matrix_4_f32_slice(gl.get_uniform_location(p,"reflectionMatrix").as_ref(),false,&[1.,0.,0.,0.,0.,1.,0.,0.,0.,0.,1.,0.,0.,0.,0.,1.]);
        gl.uniform_1_f32(gl.get_uniform_location(p,"hasReflection").as_ref(),0.);}}
    pub fn model_input_sampler<M:MultiDraw>(&mut self,core:&Core<C,M>,model:u32,name:&str,unit:u32,at:usize){
        self.model_sampler(core,model,name,unit,-1);
        let row=&mut self.models[model as usize];row.samplers.retain(|(u,_)|*u!=unit);row.input_samplers.push((at,unit));
    }
    pub fn model_input_blend(&mut self,model:u32,at:usize){self.models[model as usize].input_blend=Some(at);}

    // What every effect's draw leaves alike, set at the start of a run (three
    // drew in between): every channel written, no stencil, polygon offset or
    // alpha to coverage; the scene's depth on its unit.
    fn common<M: MultiDraw>(&self, core: &mut Core<C, M>) {
        let gl = &core.gl;
        let (state, stats) = (&mut core.state, &mut core.stats);
        state.color_mask(gl, stats, [true; 4]);
        state.alpha_to_coverage(gl, stats, false);
        unsafe {
            gl.disable(glow::STENCIL_TEST);
            gl.disable(glow::POLYGON_OFFSET_FILL);
        }
        stats.gl_calls += 2;
        self.scene_depth(core);
    }

    // The scene's depth on its unit when the client took it this frame (soft
    // particles, or an effect that reads it whatever the setting), else nothing
    // there (never read then). Bound for each draw of a run: a model's own
    // samplers may take this unit (the water's reflection puts its ripples
    // there), and an effect drawn after it would fade against that texture.
    fn scene_depth<M: MultiDraw>(&self, core: &mut Core<C, M>) {
        let depth = self.input[IN_SOFT + 5];
        let depth = if depth >= 0.0 { core.textures.get(depth as usize).copied() } else { None };
        core.state.bind_texture(&core.gl, &mut core.stats, UNIT_SCENE_DEPTH, depth);
    }

    // The frame's draw `d` as the client wrote it.
    fn entry(&self, d: usize) -> (usize, [usize; 5]) {
        let at = DRAW_AT + d * DRAW_STRIDE;
        let mut e = [0usize; 5];
        for (k, v) in e.iter_mut().enumerate() {
            *v = self.input[at + 1 + k] as usize;
        }
        (self.input[at] as usize, e)
    }

    // A view retains only data its draws and emitter uploads consume. Cold
    // batch reservations can leave large unused gaps between these ranges.
    pub(crate) fn data_ranges(&self, ranges: &mut Vec<std::ops::Range<usize>>) {
        ranges.clear();
        for owner in 0..(self.input[IN_OWNERS] as usize).min(MAX_OWNERS) {
            let e = &self.input[OWNER_AT + owner * OWNER_STRIDE..];
            if let Some(owner) = self.owners.get(e[0] as usize) {
                let at = e[3] as usize;
                if let Some(written) = crate::effect_resources::emitter_span(e[2] as usize, at, owner.rows, self.data.len()) {
                    if written > 0 { ranges.push(at..at + written * EMITTER_FLOATS); }
                }
            }
        }
        for draw in 0..(self.input[IN_DRAWS] as usize).min(MAX_DRAWS) {
            let (kind, e) = self.entry(draw);
            let range = match kind {
                KIND_BATCH | KIND_INTO => {
                    let [bi, count, from, at, capacity] = if kind == KIND_INTO { [e[0], e[1], 0, e[2], e[1].max(1 << 20)] } else { e };
                    self.batches.get(bi).and_then(|b| {
                        let capacity = if b.bounded { b.capacity } else { capacity.max(count).min(crate::effect_resources::MAX_PARTICLES) };
                        let values = b.values.iter().map(|v| v.1).sum();
                        crate::effect_resources::BatchSpan::new(count, from, at, b.stride, values, capacity, self.data.len(), b.fixed_instances, b.multiplier)
                            .filter(|s| s.count > 0).map(|s| at..s.values + values)
                    })
                }
                KIND_MESH => self.meshes.get(e[0]).and_then(|m| {
                    let [_, vertices, indices, at, _] = e;
                    if vertices == 0 || indices == 0 || (m.bounded && (vertices > m.vertex_capacity || indices > m.index_capacity)) { return None; }
                    vertices.checked_mul(m.stride).and_then(|n| at.checked_add(n))
                        .and_then(|n| n.checked_add(if m.fixed_index { 0 } else { indices }))
                        .and_then(|n| n.checked_add(if m.fixed_values.is_some() { 0 } else { m.values.iter().map(|v| v.1).sum() }))
                        .map(|end| at..end)
                }),
                KIND_MODEL => self.models.get(e[0]).and_then(|m| {
                    let values = m.values.iter().map(|v| v.1).sum::<usize>()
                        .max(m.input_samplers.iter().map(|(at, _)| at.saturating_add(1)).max().unwrap_or(0))
                        .max(m.input_blend.map_or(0,|at|at.saturating_add(1)));
                    e[2].checked_add(values).map(|end| e[2]..end)
                }),
                _ => None,
            };
            if let Some(range) = range.filter(|r| r.start < r.end && r.end <= self.data.len()) { ranges.push(range); }
        }
        ranges.sort_unstable_by_key(|r| r.start);
        let mut used = 0;
        for read in 0..ranges.len() {
            if used > 0 && ranges[read].start <= ranges[used - 1].end {
                ranges[used - 1].end = ranges[used - 1].end.max(ranges[read].end);
            } else {
                ranges[used] = ranges[read].clone(); used += 1;
            }
        }
        ranges.truncate(used);
        for range in ranges { range.start *= 4; range.end *= 4; }
    }

    // FountainJets.capture: resolve the current color into the jets' scene
    // texture at the copier's exact transparent sort position, then refresh
    // its smaller mip levels before the refracting jets sample them.
    fn copy_scene<M: MultiDraw>(&mut self, core: &mut Core<C, M>, e: [usize; 5]) {
        let (texture, width, height) = (e[0] as u32, e[1] as i32, e[2] as i32);
        // A copy smaller than the scene it copies (e[4]: the scene's width *
        // 65536 + its height) takes the whole scene, filtered down to its size.
        let source = if e[4] > 0 { ((e[4] / 65536) as i32, (e[4] % 65536) as i32) } else { (width, height) };
        unsafe {
            let external = core.multi.save_framebuffers();
            let draw = if external { None } else { core.gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING) };
            let read = if external { None } else { core.gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING) };
            let depth = e[3] != 0;
            // A framebuffer the driver rejects ends the phase with that error
            // (Core::fail) instead of aborting the client.
            let target = match core.framebuffer(if depth { None } else { Some(texture) }, if depth { Some(texture) } else { None }) {
                Ok(target) => target,
                Err(error) => {
                    if external { core.multi.restore_framebuffers(); }
                    core.fail(format!("effects scene copy: {error}"));
                    return;
                }
            };
            core.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target));
            if external { core.multi.read_saved_draw_framebuffer(); } else { core.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, draw); }
            let filter = if !depth && source != (width, height) { glow::LINEAR } else { glow::NEAREST };
            core.gl.blit_framebuffer(0, 0, source.0, source.1, 0, 0, width, height, if depth { glow::DEPTH_BUFFER_BIT } else { glow::COLOR_BUFFER_BIT }, filter);
            if !depth { core.state.bind_texture(&core.gl, &mut core.stats, 0, core.textures.get(texture as usize).copied());
            core.gl.generate_mipmap(glow::TEXTURE_2D); }
            if external { core.multi.restore_framebuffers(); } else {
                core.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, draw);
                core.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, read);
            }
            core.stats.gl_calls += 7;
        }
    }

    fn draw_offscreen<M: MultiDraw>(&mut self, core: &mut Core<C, M>, e: [usize; 5]) {
        let [batch, count, at, texture, size] = e;
        let (width, height) = ((size / 65536) as i32, (size % 65536) as i32);
        let Some(texture_id) = core.textures.get(texture).copied() else { return };
        unsafe {
            let external = core.multi.save_framebuffers();
            let draw = if external { None } else { core.gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING) };
            let mut viewport = [0i32; 4];
            core.gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            let target = match core.framebuffer(Some(texture as u32), None) {
                Ok(target) => target,
                Err(error) => {
                    if external { core.multi.restore_framebuffers(); }
                    core.fail(format!("effects offscreen draw: {error}"));
                    return;
                }
            };
            let _ = texture_id;
            core.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target));
            core.gl.viewport(0, 0, width, height);
            core.gl.clear_color(0.0, 0.0, 0.0, 0.0);
            core.state.color_mask(&core.gl, &mut core.stats, [true; 4]);
            core.gl.clear(glow::COLOR_BUFFER_BIT);
            self.bind_batch(core, batch);
            // A fixed batch (the fountains') counts fountains, each a block of
            // its seeds: give it room for every block it holds.
            // Offscreen heat haze is a normal, variable-length batch. Its
            // first draw may precede warm-up on a renderer fallback.
            let capacity = if self.batch_fixed_inputs(batch as u32) {
                crate::effect_resources::MAX_PARTICLES
            } else {
                count
            };
            self.draw_batch(core, [batch, count, 0, at, capacity]);
            if external { core.multi.restore_framebuffers(); } else { core.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, draw); }
            core.gl.viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
            core.stats.gl_calls += 8;
        }
    }

    // A batch's changed instances, interleaved into its retained buffer,
    // then one draw. Even if a warm draw was skipped or failed, keep the
    // admitted allocation when the number of live particles fluctuates.
    fn draw_batch<M: MultiDraw>(&mut self, core: &mut Core<C, M>, e: [usize; 5]) {
        self.draw_batch_rows(core, e, &[]);
    }

    // Gather each material once, before any of this view's runs draw.
    // Batch values (including pixelAngle) stay after the original planes.
    fn pack_particles(&mut self) {
        let draws = self.input[DRAW_AT..].as_chunks::<DRAW_STRIDE>().0;
        let mut valid = true;
        self.particle_order.pack(|row, slot| {
            let draw = &draws[row.draw as usize];
            let count = draw[2] as usize;
            let Some(b) = self.batches.get_mut(draw[1] as usize) else {
                valid = false;
                return false;
            };
            if count > b.capacity || b.stride != row.kind.stride() {
                valid = false;
                return false;
            }
            let data = &self.data[draw[4] as usize..];
            let out = &mut b.retained[slot as usize * b.stride..][..b.stride];
            let i = row.index as usize;
            if b.interleaved {
                out.copy_from_slice(&data[i * b.stride..][..b.stride]);
            } else {
                let mut offset = 0;
                for &size in &b.sizes {
                    let start = offset * count + i * size;
                    out[offset..offset + size].copy_from_slice(&data[start..][..size]);
                    offset += size;
                }
            }
            true
        });
        if !valid {
            self.particle_order.clear();
        }
    }

    fn draw_batch_rows<M: MultiDraw>(&mut self, core: &mut Core<C, M>, e: [usize; 5], rows: &[particle_order::Row]) {
        let [bi, count, from, at, capacity] = e;
        let Some(b) = self.batches.get_mut(bi) else { return };
        let requested=count;
        let capacity=if b.bounded{b.capacity}else{capacity.max(count).min(crate::effect_resources::MAX_PARTICLES)};
        let own_values=b.values.iter().map(|v|v.1).sum();
        let Some(span)=crate::effect_resources::BatchSpan::new(count,from,at,b.stride,own_values,capacity,self.data.len(),b.fixed_instances,b.multiplier)else{self.clipped=self.clipped.saturating_add(1);return};
        let (count,from)=(span.count,span.from);
        self.clipped=self.clipped.saturating_add(requested.saturating_sub(if b.fixed_instances{count/b.multiplier.max(1)}else{count}) as u64);
        if count==0{return;}
        let first = rows.first().map_or(0, |r| r.slot as usize);
        if !rows.is_empty() && (from != 0 || first + rows.len() > count) {
            return;
        }
        let gl = &core.gl;
        let (state, stats) = (&mut core.state, &mut core.stats);
        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(b.vbo));
            stats.gl_calls += 1;
            if !b.fixed_instances && !b.bounded && capacity > b.capacity {
                gl.buffer_data_size(glow::ARRAY_BUFFER, (capacity.max(count) * b.stride * 4) as i32, glow::DYNAMIC_DRAW);
                b.capacity = capacity.max(count);
                b.retained.resize(b.capacity*b.stride,0.);
                stats.gl_calls += 1;
            }
            if first == 0 && !b.fixed_instances && from < count && b.stride > 0 {
                let n = count - from;
                let upload = &mut b.retained[from * b.stride..count * b.stride];
                if rows.is_empty() {
                    if b.interleaved {
                        upload.copy_from_slice(&self.data[at..at+n*b.stride]);
                    } else {
                        interleave(&mut self.staging, &self.data, at, n, span.source, &b.sizes, b.stride);
                        upload.copy_from_slice(&self.staging);
                    }
                }
                gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, (from * b.stride * 4) as i32, bytes(upload));
                stats.gl_calls += 1;
            }
            let program = &mut core.programs[b.program];

            state.use_program(gl, stats, program.program);
            // Its own values, after its instances.
            let mut v=span.values;
            for (k, value) in b.values.iter().enumerate() {
                set_value(gl, stats, &mut self.held, b.value_cache[k], value, b.value_slots[k].as_ref(), &self.data[v..v + value.1], program.material_owners.get() == 3);
                v += value.1;
            }
            for constant in &b.constants{set_value(gl,stats,&mut self.held,constant.cache,&constant.value,constant.location.as_ref(),&constant.data, program.material_owners.get() == 3);}
            for &(unit, t) in &b.samplers {
                state.bind_texture(gl, stats, unit, t);
            }
            for &(unit, t) in &b.samplers_3d {
                state.bind_texture_3d(gl, stats, unit, t);
            }
            // The frame's soft particle values, and the owner's rows.
            let input = &self.input;
            let owner = b.owner.map(|o| &self.owners[o]);
            let f = |k: usize| input[IN_SOFT + k] as f32;
            let values: [Option<Value>; 5] = [
                Some(Value::F(1, [f(0), 0.0, 0.0, 0.0])),
                Some(Value::F(2, [f(1), f(2), 0.0, 0.0])),
                Some(Value::F(2, [f(3), f(4), 0.0, 0.0])),
                owner.map(|o| Value::F(1, [o.track_rows, 0.0, 0.0, 0.0])),
                owner.map(|o| Value::F(1, [o.rows as f32, 0.0, 0.0, 0.0])),
            ];
            for (k, slot) in b.slots.iter().enumerate() {
                let (Some(slot), Some(value)) = (slot, values[k]) else { continue };
                let u = &mut program.uniforms[*slot];
                if u.2 != Some(value) {
                    if let Value::F(n, v) = value {
                        if n == 1 {
                            gl.uniform_1_f32(u.1.as_ref(), v[0]);
                        } else {
                            gl.uniform_2_f32(u.1.as_ref(), v[0], v[1]);
                        }
                    }
                    u.2 = Some(value);
                    stats.gl_calls += 1;
                }
            }
            if b.texture.is_some() {
                state.bind_texture(gl, stats, UNIT_MAP, b.texture);
            }
            if let Some(o) = owner {
                state.bind_texture(gl, stats, UNIT_TRACKS, Some(o.tracks));
                state.bind_texture(gl, stats, UNIT_EMITTERS, Some(o.emitters));
            }
            // A particle material: depth tested less-or-equal and not
            // written, double-sided (or the side three draws it with), or
            // the depth state it was given.
            sides(gl, state, stats, b.side, false);
            let (test, func, write) = b.depth.unwrap_or((true, glow::LEQUAL, false));
            state.depth_test(gl, stats, test);
            state.depth_func(gl, stats, func);
            state.depth_write(gl, stats, write);
            blending(gl, state, stats, &b.blend);
            gl.bind_vertex_array(Some(b.vao));
            // GLES has no portable base-instance draw. Move only the
            // instance attributes, restoring zero for an ordinary batch.
            if first != b.first_instance {
                let mut offset = first * b.stride;
                for (&location, &size) in b.locations.iter().zip(&b.sizes) {
                    gl.vertex_attrib_pointer_f32(location, size as i32, glow::FLOAT, false, (b.stride * 4) as i32, (offset * 4) as i32);
                    offset += size;
                    stats.gl_calls += 1;
                }
                b.first_instance = first;
            }
            let count = if rows.is_empty() { count } else { rows.len() };
            gl.draw_elements_instanced(glow::TRIANGLES, b.index_count, glow::UNSIGNED_SHORT, 0, count as i32);
            core.profile.draw(b.index_count.max(0) as u64,count as u64,1);
            stats.gl_calls += 2;
            stats.pass_draws[PASS_EFFECTS] += 1;
        }
    }

    // A mesh: its vertices and indices uploaded as far as they are used,
    // then each of its passes drawn.
    fn draw_mesh<M: MultiDraw>(&mut self, core: &mut Core<C, M>, e: [usize; 5]) {
        let [mi, vertices, indices, at, _] = e;
        let Some(m) = self.meshes.get_mut(mi) else { return };
        if indices == 0 || vertices == 0 || m.passes.is_empty() {
            return;
        }
        if m.bounded && (vertices>m.vertex_capacity||indices>m.index_capacity){self.clipped=self.clipped.saturating_add(1);return;}
        let Some(end)=vertices.checked_mul(m.stride).and_then(|n|at.checked_add(n)).and_then(|n|n.checked_add(if m.fixed_index{0}else{indices})).and_then(|n|n.checked_add(if m.fixed_values.is_some(){0}else{m.values.iter().map(|v|v.1).sum()}))else{self.clipped=self.clipped.saturating_add(1);return};
        if end>self.data.len(){self.clipped=self.clipped.saturating_add(1);return;}
        let gl = &core.gl;
        let (state, stats) = (&mut core.state, &mut core.stats);
        let index_at = at + vertices * m.stride;
        let values_at = index_at + if m.fixed_index{0}else{indices};
        unsafe {
            interleave(&mut self.staging, &self.data, at, vertices, vertices, &m.sizes, m.stride);
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(m.vbo));
            if vertices > m.vertex_capacity {
                m.vertex_capacity = vertices.next_power_of_two();
                gl.buffer_data_size(glow::ARRAY_BUFFER, (m.vertex_capacity * m.stride * 4) as i32, glow::DYNAMIC_DRAW);
                stats.gl_calls += 1;
            }
            gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, bytes(&self.staging));
            // The indices through the first pass's vertex array, whose
            // element buffer they are.
            gl.bind_vertex_array(Some(m.passes[0].vao));
            if !m.fixed_index && indices > m.index_capacity {
                m.index_capacity = indices.next_power_of_two();
                gl.buffer_data_size(glow::ELEMENT_ARRAY_BUFFER, (m.index_capacity * 4) as i32, glow::DYNAMIC_DRAW);
                stats.gl_calls += 1;
            }
            if !m.fixed_index{
                m.indices.clear();let last=vertices.saturating_sub(1) as u32;
                for value in &self.data[index_at..index_at+indices]{let index=value.to_bits();let clamped=index.min(last);self.clipped=self.clipped.saturating_add(u64::from(index!=clamped));m.indices.push(clamped);}
                gl.buffer_sub_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER,0,bytes(&m.indices));
            }
            stats.gl_calls += 4;
            for pass in &m.passes {
                let program = &mut core.programs[pass.program];

                state.use_program(gl, stats, program.program);
                if let Some(l) = pass.model.as_ref() {
                    set_value(gl, stats, &mut self.held, pass.model_cache, &(Cow::Borrowed("modelMatrix"), 16, 0), Some(l), &IDENTITY, program.material_owners.get() == 3);
                }
                // The material's values, each set when the program holds another.
                let values=m.fixed_values.as_deref().unwrap_or(&self.data);
                let mut v=if m.fixed_values.is_some(){0}else{values_at};
                for (k, value) in m.values.iter().enumerate() {
                    set_value(gl, stats, &mut self.held, pass.cache[k], value, pass.slots[k].as_ref(), &values[v..v + value.1], program.material_owners.get() == 3);
                    v += value.1;
                }
                if m.texture.is_some() {
                    state.bind_texture(gl, stats, UNIT_MAP, m.texture);
                }
                sides(gl, state, stats, pass.side, false);
                state.depth_test(gl, stats, m.depth.0);
                state.depth_func(gl, stats, m.depth.1);
                state.depth_write(gl, stats, m.depth.2);
                blending(gl, state, stats, &m.blend);
                gl.bind_vertex_array(Some(pass.vao));
                gl.draw_elements(glow::TRIANGLES, indices as i32, glow::UNSIGNED_INT, 0);
                core.profile.draw(indices as u64,1,1);
                stats.gl_calls += 2;
                stats.pass_draws[PASS_EFFECTS] += 1;
            }
        }
    }

    // A model with its world matrix: the model-view matrix as three makes
    // it (the camera's inverse world times the object's, in doubles), then
    // each of its passes.
    fn draw_model<M: MultiDraw>(&mut self, core: &mut Core<C, M>, view: &View, e: [usize; 5]) {
        let [mi, matrix_at, values_at, _, _] = e;
        let Some(m) = self.models.get(mi) else { return };
        if !crate::effect_resources::model_span(matrix_at,values_at,m.values.iter().map(|v|v.1).sum(),self.matrices.len(),self.data.len()){self.clipped=self.clipped.saturating_add(1);return;}
        let mut world: Mat4 = [0.0; 16];
        world.copy_from_slice(&self.matrices[matrix_at..matrix_at + 16]);
        let model_view = math::mul(&view.camera.view, &world);
        let mut mv = [0.0f32; 16];
        for (k, v) in mv.iter_mut().enumerate() {
            *v = model_view[k] as f32;
        }
        let mirrored = math::mirrors(&world);
        // A celled model draws the cells in view: their boxes taken to world space by its matrix.
        self.ranges.clear();
        if !m.cells.is_empty() {
            let frustum = &view.camera.frustum;
            for c in &m.cells {
                let (min, max) = world_box(&world, &c.min, &c.max);
                if !frustum.aabb(&min, &max) { continue; }
                match self.ranges.last_mut() {
                    Some((first, n)) if *first + *n == c.first => *n += c.end - c.first,
                    _ => self.ranges.push((c.first, c.end - c.first)),
                }
            }
            if self.ranges.is_empty() { return; }
        }
        // three's normalMatrix, for the programs that read one.
        let mut normal = [0.0f32; 9];
        if m.passes.iter().any(|p| p.normal.is_some()) {
            for (k, v) in math::normal_matrix(&model_view).iter().enumerate() {
                normal[k] = *v as f32;
            }
        }
        let gl = &core.gl;
        let (state, stats) = (&mut core.state, &mut core.stats);
        for pass in &m.passes {
            let timer = core.profile.begin(gl);
            let program = &mut core.programs[pass.program];

            state.use_program(gl, stats, program.program);
            if let Some(l) = pass.model_view.as_ref() {
                unsafe { gl.uniform_matrix_4_f32_slice(Some(l), false, &mv) };
                stats.gl_calls += 1;
            }
            if let Some(l) = pass.normal.as_ref() {
                unsafe { gl.uniform_matrix_3_f32_slice(Some(l), false, &normal) };
                stats.gl_calls += 1;
            }
            if let Some(l) = pass.model.as_ref() {
                let w: [f32; 16] = std::array::from_fn(|k| world[k] as f32);
                unsafe { gl.uniform_matrix_4_f32_slice(Some(l), false, &w) };
                stats.gl_calls += 1;
            }
            let mut v = values_at;
            for (k, value) in m.values.iter().enumerate() {
                set_value(gl, stats, &mut self.held, pass.cache[k], value, pass.slots[k].as_ref(), &self.data[v..v + value.1], program.material_owners.get() == 3);
                v += value.1;
            }
            if m.texture.is_some() {
                state.bind_texture(gl, stats, UNIT_MAP, m.texture);
            }
            for &(unit, t) in &m.samplers {
                state.bind_texture(gl, stats, unit, t);
            }
            for &(at,unit) in &m.input_samplers {
                let id=self.data.get(values_at+at).copied().unwrap_or(-1.);
                state.bind_texture(gl,stats,unit,if id<0.{None}else{core.textures.get(id as usize).copied()});
            }
            sides(gl, state, stats, pass.side, mirrored);
            state.depth_test(gl, stats, m.depth.0);
            state.depth_func(gl, stats, m.depth.1);
            state.depth_write(gl, stats, m.depth.2);
            if m.input_blend.is_some_and(|at|self.data.get(values_at+at).copied().unwrap_or(0.)>0.){state.blend(gl,stats,false);}else{blending(gl, state, stats, &m.blend);}
            let geo = &core.geometries[pass.geometry];
            unsafe {
                if program.depth_clamp { gl.enable(glow::DEPTH_CLAMP); stats.gl_calls += 1; }
                gl.bind_vertex_array(Some(geo.vao));
                if self.ranges.is_empty() {
                    gl.draw_elements(glow::TRIANGLES, geo.index_count, geo.index_type, 0);
                    core.profile.draw(geo.index_count.max(0) as u64,1,1);
                } else {
                    self.counts.clear();self.offsets.clear();
                    for &(first, count) in &self.ranges { self.counts.push(count as i32); self.offsets.push(first as i32 * geo.index_bytes); }
                    core.multi.multi_draw(glow::TRIANGLES, &mut self.counts, geo.index_type, &mut self.offsets);
                    core.profile.draw(self.counts.iter().map(|n| *n as u64).sum(),1,core.multi.multi_draw_calls(self.ranges.len()));
                }
                if program.depth_clamp { gl.disable(glow::DEPTH_CLAMP); stats.gl_calls += 1; }
            }
            stats.gl_calls += 2;
            stats.pass_draws[PASS_EFFECTS] += 1;
            core.profile.end(gl, pass.profile, timer);
        }
    }

    // The emitters of each owner the frame's analytic batches read: its
    // rows (made again when the client's texture has a new size), those
    // written uploaded.
    fn upload_owners<M: MultiDraw>(&mut self, core: &mut Core<C, M>) {
        let owners = (self.input[IN_OWNERS] as usize).min(MAX_OWNERS);
        let gl = &core.gl;
        let (state, stats) = (&mut core.state, &mut core.stats);
        for k in 0..owners {
            let e = &self.input[OWNER_AT + k * OWNER_STRIDE..OWNER_AT + (k + 1) * OWNER_STRIDE];
            let (o, rows, written, at) = (e[0] as usize, e[1] as usize, e[2] as usize, e[3] as usize);
            let Some(owner) = self.owners.get_mut(o) else { continue };
            unsafe {
                state.bind_texture(gl, stats, UNIT_EMITTERS, Some(owner.emitters));
                let Some(written)=crate::effect_resources::emitter_span(written,at,owner.rows,self.data.len())else{self.clipped=self.clipped.saturating_add(1);continue};
                if rows!=owner.rows{self.clipped=self.clipped.saturating_add(1);}
                if written > 0 {
                    // Rows as they are: whatever three's last upload left
                    // these at would flip or premultiply them.
                    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
                    gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, 3, written as i32, glow::RGBA, glow::FLOAT,
                        glow::PixelUnpackData::Slice(Some(bytes(&self.data[at..at + written * EMITTER_FLOATS]))));
                    stats.gl_calls += 4;
                }
            }
        }
    }
}

// The effects as a source of the transparent list's items: each of the
// frame's draws one item, with the key the client wrote for it, z worked out
// as three works it out; the owners' emitters uploaded as the list is made.
impl<C: HasContext, M: MultiDraw> Source<C, M> for EffectsPass<C> {
    fn emit(&mut self, core: &mut Core<C, M>, view: &View, source: u32, items: &mut Vec<Item>) {
        let draws = (self.input[IN_DRAWS] as usize).min(MAX_DRAWS);
        if draws == 0 {
            return;
        }
        self.upload_owners(core);
        self.particle_order.collect(&self.input, &self.data);
        let v = &view.camera.view;
        self.particle_order.sort_view([v[2] as f32, v[6] as f32, v[10] as f32], v[14] as f32, &view.view_projection, 0.);
        self.pack_particles();
        // Keep the two scene-copy boundaries and the bounded transparent
        // list. Each placeholder draws its runs from the same publication.
        let (sprites, front) = self.particle_order.split();
        for (part, rows, order) in [(0, sprites, 10.), (1, front, 11.)] {
            if let Some(first) = rows.first() {
                let draw = if part == 0 { self.particle_order.anchor() } else { first.draw as usize };
                let at = DRAW_AT + draw * DRAW_STRIDE + DRAW_KEY;
                items.push(Item {
                    group_order: self.input[at], render_order: order,
                    z: three_z(&view.view_projection, None, &[0.; 3]), id: self.input[at + 5],
                    source, batch: 0, record: MAX_DRAWS as u32 + part,
                });
            }
        }
        for d in 0..draws {
            if self.particle_order.includes(d) {
                continue;
            }
            // A model three culls by its bounding sphere, through its world
            // matrix (not one it does not cull: a radius below 0).
            if let (KIND_MODEL, e) = self.entry(d) {
                let Some(m) = self.models.get(e[0]) else { continue };
                if !crate::effect_resources::model_span(e[1],e[2],m.values.iter().map(|v|v.1).sum(),self.matrices.len(),self.data.len()){self.clipped=self.clipped.saturating_add(1);continue;}
                if m.sphere.1 >= 0.0 {
                    let mut world: Mat4 = [0.0; 16];
                    world.copy_from_slice(&self.matrices[e[1]..e[1] + 16]);
                    let (center, radius) = math::sphere_to_world(&world, &m.sphere.0, m.sphere.1);
                    if !view.camera.frustum.sphere(&center, radius) {
                        continue;
                    }
                }
            }
            let k = &self.input[DRAW_AT + d * DRAW_STRIDE + DRAW_KEY..DRAW_AT + (d + 1) * DRAW_STRIDE];
            // One batch for all: consecutive effects in the list are one
            // run (draw_run draws its items in turn), set up once.
            items.push(Item {
                group_order: k[0], render_order: k[1], z: three_z(&view.view_projection, None, &[k[2], k[3], k[4]]), id: k[5],
                source, batch: 0, record: d as u32,
            });
        }
    }

    fn draw_run(&mut self, core: &mut Core<C, M>, view: &View, run: &[Item]) {
        let timer=core.profile.begin(&core.gl);
        self.common(core);
        for item in run {
            self.scene_depth(core);
            if item.record as usize >= MAX_DRAWS {
                let order = std::mem::take(&mut self.particle_order);
                let (sprites, front) = order.split();
                let rows = if item.record as usize == MAX_DRAWS { sprites } else { front };
                for group in rows.chunk_by(|a, b| a.draw == b.draw) {
                    let (_, entry) = self.entry(group[0].draw as usize);
                    self.draw_batch_rows(core, entry, group);
                }
                self.particle_order = order;
                continue;
            }
            match self.entry(item.record as usize) {
                (KIND_BATCH, e) => self.draw_batch(core, e),
                (KIND_MESH, e) => self.draw_mesh(core, e),
                (KIND_MODEL, e) => self.draw_model(core, view, e),
                (KIND_COPY, e) => self.copy_scene(core, e),
                (KIND_INTO, e) => self.draw_offscreen(core, e),
                _ => {}
            }
        }
        core.profile.end(&core.gl,"particles",timer);
    }
}

// A box (min, max) through a world matrix: the box around its eight corners.
fn world_box(world: &Mat4, min: &[f64; 3], max: &[f64; 3]) -> ([f64; 3], [f64; 3]) {
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for k in 0..8 {
        let p = [if k & 1 == 0 { min[0] } else { max[0] }, if k & 2 == 0 { min[1] } else { max[1] }, if k & 4 == 0 { min[2] } else { max[2] }];
        for a in 0..3 {
            let v = world[a] * p[0] + world[4 + a] * p[1] + world[8 + a] * p[2] + world[12 + a];
            lo[a] = lo[a].min(v); hi[a] = hi[a].max(v);
        }
    }
    (lo, hi)
}

#[cfg(test)]
mod failure_tests {
    use super::{particle_errors, WarmError};

    #[test]
    fn device_loss_cannot_be_downgraded_by_an_optional_effect_or_an_earlier_error() {
        let check = |errors: &[u32], before| {
            let mut input = errors.iter().copied();
            particle_errors(|| input.next().unwrap_or(glow::NO_ERROR), before)
        };
        let earlier = glow::INVALID_OPERATION;
        assert_eq!(check(&[earlier], true), Ok(()));
        assert!(matches!(check(&[earlier], false), Err(WarmError::Unavailable(_))));
        for before in [true, false] {
            for fault in [glow::CONTEXT_LOST, glow::OUT_OF_MEMORY] {
                let err = check(&[earlier, fault], before).unwrap_err();
                assert!(matches!(err.batch(2, 80), WarmError::Device(_)));
            }
            assert!(matches!(particle_errors(|| earlier, before), Err(WarmError::Device(_))));
        }
    }
}
