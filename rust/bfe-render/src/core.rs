// The GL context and multi-draw implementation shared by the renderer, the programs made from three's GLSL, the
// geometries and textures the client registered, the far scene's image, the
// inputs the client writes each frame (the frame block's values and the
// passes' records as f64, the drawn soldiers' bones as f32), a frame block
// for each view, the GL state the passes leave behind them, and the stats of
// the phase being drawn.
//
// A phase (renderer.rs) starts from nothing known about the GL state, since
// three drew in between, and each pass changes only what differs from what
// the last draw left (GlState), counting every call it makes.
use crate::math::{self, Frustum, Mat4};
use crate::shader::{self, Kind, FRAME_FLOATS, FRAME_LIGHT_COUNT, LAMP_TABLE_WIDTH, LIGHT2_FLOATS, MAX_LIGHTS, SHADOW_FLOATS, WORLD_LAMP_UNIFORMS};
use glow::HasContext;

// Fixed texture units.
pub const UNIT_MAP: u32 = 0;
pub const UNIT_FAR: u32 = 1;
pub const UNIT_BUMP: u32 = 2;
pub const UNIT_BONES: u32 = 14;
pub const UNIT_INSTANCES: u32 = 15;
// The tree canopies' state texture, and the terrain's layers.
pub const UNIT_TREE_STATES: u32 = 3;
pub const UNIT_LAYER1: u32 = 4;
pub const UNIT_DETAIL: u32 = 5;
pub const UNIT_LAYERS: u32 = 6; // layerMap0..7: 6..13
// The Enhanced inputs: the shadow cascades' depth maps (cascadeMaps[i] on
// 16 + i), the lamp table, and the jetpack flame's noise volume (a
// sampler3D: effects.rs), and the 2005 moving casters' own depth for the three
// nearest cascades, one cell of one atlas each (unitAtlas on 22: shadows.rs in
// the client; the third carries a prop's or a soldier's shadow out past the
// casters' 70 m, and one texture unit holds all three).
pub const UNIT_CASCADES: u32 = 16;
pub const UNIT_LAMPS: u32 = 20;
pub const UNIT_FLAME_NOISE: u32 = 21;
pub const UNIT_UNIT_SHADOWS: u32 = 22;
pub const UNIT_SHADOW_MAPS: usize = 3;
pub const UNITS: usize = 23;
const SAMPLERS: &[(&str, u32)] = &[("map", UNIT_MAP), ("farMap", UNIT_FAR), ("bumpMap", UNIT_BUMP), ("boneTexture", UNIT_BONES), ("bfeInstances", UNIT_INSTANCES),
    ("treeStates", UNIT_TREE_STATES), ("layer1Map", UNIT_LAYER1), ("environmentMap", UNIT_LAYER1), ("detailMap", UNIT_DETAIL),
    ("layerMap0", UNIT_LAYERS), ("layerMap1", UNIT_LAYERS + 1), ("layerMap2", UNIT_LAYERS + 2), ("layerMap3", UNIT_LAYERS + 3),
    ("layerMap4", UNIT_LAYERS + 4), ("layerMap5", UNIT_LAYERS + 5), ("layerMap6", UNIT_LAYERS + 6), ("layerMap7", UNIT_LAYERS + 7),
    ("bfeLamps", UNIT_LAMPS)];

// The texture targets other than TEXTURE_2D a unit's binding is kept for
// (GlState::bind_texture_target).
const TARGETS: [u32; 3] = [glow::TEXTURE_CUBE_MAP, glow::TEXTURE_3D, glow::TEXTURE_2D_ARRAY];

// The views a frame draws, each with a frame block of its own: the near
// scene, the far scene (its own camera range), the first-person view scene,
// one spare (a mirror's near scene), and the far scene seen from a water's
// mirror (reflect, drawn before the frame's own far scene).
pub const VIEW_NEAR: usize = 0;
pub const VIEW_FAR: usize = 1;
pub const VIEW_FIRST_PERSON: usize = 2;
pub const VIEW_SPARE: usize = 3;
pub const VIEW_FAR_MIRROR: usize = 4;
// The near scene's frame block with the actors' own fade (renderer.rs actor_fade).
pub const VIEW_ACTORS: usize = 5;
pub const VIEWS: usize = 6;
// Where the shadow receivers read BfeShadow (shader.rs); BfeFrame is 0.
pub const SHADOW_BINDING: u32 = 1;
// Where extended lighting shaders read BfeLight2 (shader.rs).
pub const LIGHT2_BINDING: u32 = 2;

// The passes, in the order the renderer makes them and its stats count
// their draws.
pub const PASS_WORLD: usize = 0;
pub const PASS_INSTANCES: usize = 1;
pub const PASS_FAR: usize = 2;
pub const PASS_TERRAIN: usize = 3;
pub const PASS_TRANSPARENT: usize = 4;
pub const PASS_EFFECTS: usize = 5;
pub const PASS_FOLIAGE: usize = 6;
pub const PASS_VIEW: usize = 7;
pub const PASS_POST: usize = 8;
pub const PASS_HUD: usize = 9;
pub const PASS_WATER: usize = 10;
// The Enhanced passes: the shadow cascades (shadow.rs), the temporal
// upscaler's motion (motion.rs), the Enhanced tree canopies (canopies.rs).
pub const PASS_SHADOW: usize = 11;
pub const PASS_MOTION: usize = 12;
pub const PASS_CANOPIES: usize = 13;
pub const PASS_SCREEN: usize = 14;
pub const PASSES: usize = 15;

// The multi-draw call and platform framebuffer hooks.
pub trait MultiDraw {
    fn multi_draw(&self, mode: u32, counts: &mut [i32], element_type: u32, offsets: &mut [i32]);
    fn multi_draw_calls(&self, ranges: usize) -> u64 { ranges as u64 }
    // The platform owns any framebuffer handles saved during sorted blits.
    fn save_framebuffers(&mut self) -> bool { false }
    fn read_saved_draw_framebuffer(&self) {}
    fn restore_framebuffers(&self) {}
    // The platform reports loss before a temporal draw can commit history.
    fn context_lost(&self) -> bool { false }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Value {
    F(usize, [f32; 4]),
    I(i32),
}

pub(crate) struct Program<C: HasContext> {
    pub(crate) program: C::Program,
    pub(crate) depth_clamp: bool,
    // Effects and retained basic objects can share a catalog program. Their
    // separate value caches are valid only while that program has one owner.
    pub(crate) material_owners: std::cell::Cell<u8>,
    // Uniforms set from a draw's material (light-region values...), each with
    // the value the program holds now.
    pub(crate) uniforms: Vec<(String, Option<C::UniformLocation>, Option<Value>)>,
    pub(crate) zero_lights: Option<C::UniformLocation>,
    pub(crate) zero_light_count: Option<C::UniformLocation>,
    pub(crate) instance_base: Option<C::UniformLocation>,
    pub(crate) lights: Vec<f32>,
    pub(crate) light_count: i32,
}

pub(crate) struct Geometry<C: HasContext> {
    pub(crate) vao: C::VertexArray,
    pub(crate) buffers: Vec<C::Buffer>,
    pub(crate) index_type: u32,
    pub(crate) index_bytes: i32,
    pub(crate) index_count: i32,
    pub(crate) groups: Vec<(i32, i32)>,
    pub(crate) primitive: u32,
    pub(crate) first: i32,
    pub(crate) indexed: bool,
    pub(crate) line_width: f32,
    // An upload the driver did not take in full (buffer_upload): the geometry
    // draws nothing rather than reading past a buffer.
    pub(crate) short: bool,
}

impl<C: HasContext> Geometry<C> {
    pub(crate) fn set_index_count(&mut self, count: usize) {
        let count = count.min(i32::MAX as usize) as i32;
        self.index_count = count;
        // A single whole-mesh group tracks the active index prefix as dynamic
        // geometries (such as pooled character cloth) shrink or grow on reuse.
        if let [(0, group_count)] = self.groups.as_mut_slice() {
            *group_count = count;
        }
    }

    pub(crate) fn draw_range(&self, group: usize, use_groups: bool) -> (i32, i32) {
        if !use_groups || self.groups.is_empty() {
            (0, self.index_count)
        } else {
            self.groups.get(group).copied().unwrap_or((0, self.index_count))
        }
    }
}

// What a phase counts. The first five are what the client has always read
// (the near phase's world and instanced draws, its instances, program
// switches and GL calls); each pass's draws follow, in pass order.
#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub world_draws: u32,
    pub instance_draws: u32,
    pub instances: u32,
    pub program_switches: u32,
    pub gl_calls: u32,
    pub pass_draws: [u32; PASSES],
}

impl Stats {
    // As a phase returns them to the client.
    pub fn values(&self) -> Vec<u32> {
        let mut v = vec![self.world_draws, self.instance_draws, self.instances, self.program_switches, self.gl_calls];
        v.extend_from_slice(&self.pass_draws);
        v
    }
}

// What the passes of a view read from its frame block: the camera's view
// matrix and frustum (three's, in f64), and how many of the frame's point
// lights there are.
pub struct Camera {
    pub view: Mat4,
    pub frustum: Frustum,
    pub light_count: usize,
}

// The GL state as the passes left it, None where it is unknown: a call is
// made only when a draw wants something else. reset() at a phase's start,
// as three may have changed anything since. Each call is counted in the
// phase's stats.
pub struct GlState<C: HasContext> {
    program: Option<C::Program>,
    cull: Option<u32>,
    alpha_to_coverage: Option<bool>,
    depth_write: Option<bool>,
    front: Option<u32>,
    unit: Option<u32>,
    bound: [Option<Option<C::Texture>>; UNITS],
    // What each unit holds for the other targets (bind_texture_target):
    // cube maps, 3D textures and 2D arrays, in TARGETS' order.
    bound_targets: [[Option<Option<C::Texture>>; 3]; UNITS],
    // For the passes that blend or test depth otherwise; the near phase's
    // opaque passes only set them once, at its start.
    blend: Option<bool>,
    blend_equation: Option<(u32, u32)>,
    blend_func: Option<(u32, u32, u32, u32)>,
    depth_test: Option<bool>,
    depth_func: Option<u32>,
    color_mask: Option<[bool; 4]>,
}

impl<C: HasContext> Default for GlState<C> {
    fn default() -> Self {
        GlState {
            program: None, cull: None, alpha_to_coverage: None, depth_write: None, front: None, unit: None, bound: [None; UNITS],
            bound_targets: [[None; 3]; UNITS],
            blend: None, blend_equation: None, blend_func: None, depth_test: None, depth_func: None, color_mask: None,
        }
    }
}

impl<C: HasContext> GlState<C> {
    pub fn reset(&mut self) {
        *self = GlState::default();
    }

    pub fn use_program(&mut self, gl: &C, stats: &mut Stats, program: C::Program) {
        if self.program != Some(program) {
            unsafe { gl.use_program(Some(program)) };
            self.program = Some(program);
            stats.program_switches += 1;
            stats.gl_calls += 1;
        }
    }

    pub fn bind_texture(&mut self, gl: &C, stats: &mut Stats, unit: u32, texture: Option<C::Texture>) {
        if self.bound[unit as usize] != Some(texture) {
            if self.unit != Some(unit) {
                unsafe { gl.active_texture(glow::TEXTURE0 + unit) };
                self.unit = Some(unit);
                stats.gl_calls += 1;
            }
            unsafe { gl.bind_texture(glow::TEXTURE_2D, texture) };
            self.bound[unit as usize] = Some(texture);
            stats.gl_calls += 1;
        }
    }

    // A texture on a unit for one of the other targets a sampler reads (a
    // cube map: the sky probe; a 3D texture: noise volumes; a 2D array), or
    // TEXTURE_2D (bind_texture). A unit holds one texture a target; a draw
    // must not read two targets of one unit.
    pub fn bind_texture_target(&mut self, gl: &C, stats: &mut Stats, unit: u32, target: u32, texture: Option<C::Texture>) {
        let slot = match TARGETS.iter().position(|&t| t == target) {
            Some(slot) => slot,
            None => return self.bind_texture(gl, stats, unit, texture),
        };
        if self.bound_targets[unit as usize][slot] != Some(texture) {
            if self.unit != Some(unit) {
                unsafe { gl.active_texture(glow::TEXTURE0 + unit) };
                self.unit = Some(unit);
                stats.gl_calls += 1;
            }
            unsafe { gl.bind_texture(target, texture) };
            self.bound_targets[unit as usize][slot] = Some(texture);
            stats.gl_calls += 1;
        }
    }

    // A 3D texture (a sampler3D's: three's Data3DTexture) on a unit.
    pub fn bind_texture_3d(&mut self, gl: &C, stats: &mut Stats, unit: u32, texture: Option<C::Texture>) {
        self.bind_texture_target(gl, stats, unit, glow::TEXTURE_3D, texture);
    }

    // A material's side as three culls it: 0 front (back faces culled), 1
    // back (front faces culled), 2 both (no culling).
    pub fn cull(&mut self, gl: &C, stats: &mut Stats, side: u32) {
        if self.cull != Some(side) {
            unsafe {
                match side {
                    2 => gl.disable(glow::CULL_FACE),
                    s => {
                        if self.cull.is_none() || self.cull == Some(2) {
                            gl.enable(glow::CULL_FACE);
                            stats.gl_calls += 1;
                        }
                        gl.cull_face(if s == 1 { glow::FRONT } else { glow::BACK });
                    }
                }
            }
            self.cull = Some(side);
            stats.gl_calls += 1;
        }
    }

    pub fn alpha_to_coverage(&mut self, gl: &C, stats: &mut Stats, on: bool) {
        if self.alpha_to_coverage != Some(on) {
            unsafe {
                if on { gl.enable(glow::SAMPLE_ALPHA_TO_COVERAGE) } else { gl.disable(glow::SAMPLE_ALPHA_TO_COVERAGE) }
            }
            self.alpha_to_coverage = Some(on);
            stats.gl_calls += 1;
        }
    }

    pub fn depth_write(&mut self, gl: &C, stats: &mut Stats, on: bool) {
        if self.depth_write != Some(on) {
            unsafe { gl.depth_mask(on) };
            self.depth_write = Some(on);
            stats.gl_calls += 1;
        }
    }

    // A draw's culling, alpha to coverage and depth write, in that order.
    pub fn set_state(&mut self, gl: &C, stats: &mut Stats, cull: u32, alpha_to_coverage: bool, depth_write: bool) {
        self.cull(gl, stats, cull);
        self.alpha_to_coverage(gl, stats, alpha_to_coverage);
        self.depth_write(gl, stats, depth_write);
    }

    pub fn front_face(&mut self, gl: &C, stats: &mut Stats, front: u32) {
        if self.front != Some(front) {
            unsafe { gl.front_face(front) };
            self.front = Some(front);
            stats.gl_calls += 1;
        }
    }

    pub fn blend(&mut self, gl: &C, stats: &mut Stats, on: bool) {
        if self.blend != Some(on) {
            unsafe {
                if on { gl.enable(glow::BLEND) } else { gl.disable(glow::BLEND) }
            }
            self.blend = Some(on);
            stats.gl_calls += 1;
        }
    }

    pub fn blend_equation(&mut self, gl: &C, stats: &mut Stats, rgb: u32, alpha: u32) {
        if self.blend_equation != Some((rgb, alpha)) {
            unsafe { gl.blend_equation_separate(rgb, alpha) };
            self.blend_equation = Some((rgb, alpha));
            stats.gl_calls += 1;
        }
    }

    pub fn blend_func(&mut self, gl: &C, stats: &mut Stats, src_rgb: u32, dst_rgb: u32, src_alpha: u32, dst_alpha: u32) {
        let func = (src_rgb, dst_rgb, src_alpha, dst_alpha);
        if self.blend_func != Some(func) {
            unsafe { gl.blend_func_separate(src_rgb, dst_rgb, src_alpha, dst_alpha) };
            self.blend_func = Some(func);
            stats.gl_calls += 1;
        }
    }

    pub fn depth_test(&mut self, gl: &C, stats: &mut Stats, on: bool) {
        if self.depth_test != Some(on) {
            unsafe {
                if on { gl.enable(glow::DEPTH_TEST) } else { gl.disable(glow::DEPTH_TEST) }
            }
            self.depth_test = Some(on);
            stats.gl_calls += 1;
        }
    }

    pub fn depth_func(&mut self, gl: &C, stats: &mut Stats, func: u32) {
        if self.depth_func != Some(func) {
            unsafe { gl.depth_func(func) };
            self.depth_func = Some(func);
            stats.gl_calls += 1;
        }
    }

    pub fn color_mask(&mut self, gl: &C, stats: &mut Stats, mask: [bool; 4]) {
        if self.color_mask != Some(mask) {
            unsafe { gl.color_mask(mask[0], mask[1], mask[2], mask[3]) };
            self.color_mask = Some(mask);
            stats.gl_calls += 1;
        }
    }
}

pub struct Core<C: HasContext, M: MultiDraw> {
    pub gl: C,
    // Native preparation cadence replaces WebGLInfo.render.frame.
    pub scene_stamp: u32,
    pub(crate) multi: M,
    pub(crate) programs: Vec<Program<C>>,
    pub(crate) owned_programs: Vec<(String, u32)>,
    pub(crate) instance_programs: Vec<usize>,
    // Catalog programs built by this context (`add_owned_program`), and the
    // longest of those builds (seconds): what a loading step can expect one
    // such build to cost.
    pub(crate) builds: u32,
    pub(crate) longest_build: f64,
    /// What the driver's compiler and linker say about programs it ACCEPTS (warnings), kept
    /// when a check asks for it (`Some`): the renderer smoke records them for each program. A
    /// refusal is the build's error as before. `None` in play: the logs are not read.
    pub driver_notes: Option<Vec<String>>,
    /// The textures one fragment shader may read while a developer's switch holds every
    /// program to the number all drivers promise (driver.rs): a program that reads more is
    /// refused as such a driver's linker would refuse it. `None` in play: the driver's own
    /// linker keeps its own limit.
    pub fragment_units: Option<i32>,
    pub(crate) geometries: Vec<Geometry<C>>,
    pub(crate) textures: Vec<C::Texture>,
    pub(crate) far_map: Option<C::Texture>,
    frame_ubos: [C::Buffer; VIEWS],
    // Framebuffers of the renderer's own over registered textures (colour,
    // depth), by the texture ids they were made for.
    framebuffers: Vec<(Option<u32>, Option<u32>, C::Framebuffer)>,
    // The shadow receivers' block (shader.rs BfeShadow): what the client wrote
    // (f64, in the block's float layout), as uploaded (f32), its buffer, and
    // the cascades' depth maps (none: shadows off, nothing bound or sent).
    pub shadow_input: Vec<f64>,
    shadow: Vec<f32>,
    shadow_ubo: C::Buffer,
    shadow_maps: Vec<C::Texture>,
    unit_maps: Vec<C::Texture>,
    // Extended lighting block (shader.rs BfeLight2): second global directional light,
    // glow boost, and up to four world-space light/shadow regions. Dormant on 2004 maps.
    pub light2_input: Vec<f64>,
    light2: Vec<f32>,
    light2_ubo: C::Buffer,
    light2_active: bool,
    light2_dirty: bool,
    // The lamp table (shader.rs LAMP_*): every lamp source of the map, two
    // texels a source; uploaded at the next phase when it changed.
    lamp_texture: C::Texture,
    lamps: Vec<f32>,
    lamps_dirty: bool,
    // The frame block as last uploaded (f32, as three uploads it).
    pub(crate) frame: Vec<f32>,
    pub input: Vec<f64>,
    pub bones: Vec<f32>,
    pub state: GlState<C>,
    pub stats: Stats,
    pub profile: crate::profile::Profile<C>,
    // A timestamp query the frame writes (and takes) where the scene's own passes end and the
    // window-size work (present blit or post chain, HUD) begins: dynamic resolution's split.
    pub scene_end_mark: Option<C::Query>,
    pub log: Vec<String>,
    // The first failure a pass met where it cannot return one (a draw run inside
    // the transparent sort); the phase's end hands it back to the client as its error.
    pub fault: Option<String>, pub canvas_framebuffer: Option<C::Framebuffer>,
    // GL objects the passes made for this renderer and never delete themselves: deleted with the
    // renderer's own (Drop), since the context outlives every battle.
    held: std::cell::RefCell<Vec<Held<C>>>,
}

pub(crate) enum Held<C: HasContext> {
    Buffer(C::Buffer),
    VertexArray(C::VertexArray),
    Texture(C::Texture),
    Framebuffer(C::Framebuffer),
}

pub(crate) fn upload_texture<C: HasContext>(gl: &C, width: i32, height: i32) -> C::Texture {
    unsafe {
        let t = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA32F as i32, width, height, 0, glow::RGBA, glow::FLOAT, glow::PixelUnpackData::Slice(None));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
        t
    }
}

// A new buffer's contents, checked: the driver's size must be the data's. A
// short one is sent once more, and when it is still short the caller's
// geometry is marked to draw nothing (a missing object for a frame, never a
// GL error on its draw). Load-time only: geometries are made once.
pub(crate) unsafe fn buffer_upload<C: HasContext>(gl: &C, target: u32, data: &[u8]) -> bool {
    for _ in 0..2 {
        gl.buffer_data_u8_slice(target, data, glow::STATIC_DRAW);
        if gl.get_buffer_parameter_i32(target, glow::BUFFER_SIZE) as usize == data.len() { return true; }
    }
    false
}

pub(crate) fn bytes<T>(v: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, std::mem::size_of_val(v)) }
}

impl<C: HasContext, M: MultiDraw> Core<C, M> {
    // input_len and bones_len: the inputs' sizes, the frame block's values
    // and every pass's records (instances.rs), and the bones.
    pub fn new(gl: C, multi: M, input_len: usize, bones_len: usize) -> Core<C, M> {
        let frame_ubos = std::array::from_fn(|_| unsafe {
            let ubo = gl.create_buffer().unwrap();
            gl.bind_buffer(glow::UNIFORM_BUFFER, Some(ubo));
            gl.buffer_data_size(glow::UNIFORM_BUFFER, (FRAME_FLOATS * 4) as i32, glow::DYNAMIC_DRAW);
            gl.bind_buffer(glow::UNIFORM_BUFFER, None);
            ubo
        });
        let shadow_ubo = unsafe {
            let ubo = gl.create_buffer().unwrap();
            gl.bind_buffer(glow::UNIFORM_BUFFER, Some(ubo));
            gl.buffer_data_size(glow::UNIFORM_BUFFER, (SHADOW_FLOATS * 4) as i32, glow::DYNAMIC_DRAW);
            gl.bind_buffer(glow::UNIFORM_BUFFER, None);
            ubo
        };
        let light2_ubo = unsafe {
            let ubo = gl.create_buffer().unwrap();
            gl.bind_buffer(glow::UNIFORM_BUFFER, Some(ubo));
            gl.buffer_data_size(glow::UNIFORM_BUFFER, (LIGHT2_FLOATS * 4) as i32, glow::DYNAMIC_DRAW);
            gl.bind_buffer(glow::UNIFORM_BUFFER, None);
            ubo
        };
        let lamp_texture = upload_texture(&gl, 1, 1);
        unsafe { gl.bind_texture(glow::TEXTURE_2D, None) };
        Core {
            gl, multi, scene_stamp: 0, programs: vec![], owned_programs: vec![], instance_programs: vec![], builds: 0, longest_build: 0., driver_notes: None,
            fragment_units: crate::driver::Without::from_environment().units.then_some(crate::driver::UNITS_PROMISED), geometries: vec![], textures: vec![], far_map: None, frame_ubos, framebuffers: vec![],
            shadow_input: vec![0.0; SHADOW_FLOATS], shadow: vec![0.0; SHADOW_FLOATS], shadow_ubo, shadow_maps: vec![], unit_maps: vec![],
            light2_input: vec![0.0; LIGHT2_FLOATS], light2: vec![0.0; LIGHT2_FLOATS], light2_ubo, light2_active: false, light2_dirty: false,
            lamp_texture, lamps: vec![], lamps_dirty: false, frame: vec![0.0; FRAME_FLOATS],
            input: vec![0.0; input_len], bones: vec![0.0; bones_len], state: GlState::default(), stats: Stats::default(), profile: crate::profile::Profile::default(), scene_end_mark: None, log: vec![], fault: None, canvas_framebuffer: None,
            held: Default::default(),
        }
    }

    // Record a GL object a pass made, to be deleted when this renderer is dropped. Only for objects
    // the pass never deletes itself: GL reuses names, so a second delete could hit another owner's.
    pub(crate) fn hold_buffer(&self, b: C::Buffer) -> C::Buffer { self.held.borrow_mut().push(Held::Buffer(b)); b }
    pub(crate) fn hold_vertex_array(&self, v: C::VertexArray) -> C::VertexArray { self.held.borrow_mut().push(Held::VertexArray(v)); v }
    pub fn hold_texture(&self, t: C::Texture) -> C::Texture { self.held.borrow_mut().push(Held::Texture(t)); t }
    // Delete a held buffer now (a pass replacing one of its own).
    pub(crate) fn release_buffer(&self, b: C::Buffer) {
        self.held.borrow_mut().retain(|h| !matches!(h, Held::Buffer(x) if *x == b));
        unsafe { self.gl.delete_buffer(b) };
    }
    pub fn hold_framebuffer(&self, f: C::Framebuffer) -> C::Framebuffer { self.held.borrow_mut().push(Held::Framebuffer(f)); f }
    pub(crate) fn release_framebuffer(&self, f: C::Framebuffer) {
        self.held.borrow_mut().retain(|h| !matches!(h, Held::Framebuffer(x) if *x == f));
        unsafe { self.gl.delete_framebuffer(f) };
    }

    /// Borrow a registered sample in another pass sharing the same graphics context.
    pub fn sample_texture(&self, id: u32) -> Option<C::Texture> {
        self.textures.get(id as usize).copied()
    }

    pub fn add_texture(&mut self, t: C::Texture) -> u32 {
        self.textures.push(t);
        (self.textures.len() - 1) as u32
    }

    // Logical samples survive immutable image/depth storage replacement. FBO
    // cache rows also keep their ids, because retained passes address them;
    // rebuild their GL attachments before the next shadow draw or depth copy.
    pub fn replace_sample_texture(&mut self, id: usize, texture: C::Texture) -> Result<C::Texture, String> {
        let old = *self.textures.get(id).ok_or("Unknown sample texture")?;
        self.textures[id] = texture;
        if self.far_map == Some(old) { self.far_map = Some(texture); }
        for map in self.shadow_maps.iter_mut().chain(self.unit_maps.iter_mut()) { if *map == old { *map = texture; } }
        if old != texture {
            for i in 0..self.framebuffers.len() {
                let (color, depth, previous) = self.framebuffers[i];
                if color == Some(id as u32) || depth == Some(id as u32) {
                    let replacement = self.make_framebuffer(color, depth)?;
                    unsafe { self.gl.delete_framebuffer(previous); }
                    self.framebuffers[i].2 = replacement;
                }
            }
        }
        self.state.reset();
        Ok(old)
    }

    pub fn configure_instance_programs(&mut self,cascades:u32,lamps:bool)->Result<(),String>{
        for(key,id)in self.instance_program_keys(){self.configure_instance_program(&key,id,cascades,lamps)?;}
        self.state.reset();Ok(())
    }
    /// The programs `configure_instance_programs` revisits, in its order; a
    /// loading step goes through them one at a time
    /// (`configure_instance_program`, then `state.reset`).
    pub fn instance_program_keys(&self)->Vec<(String,u32)>{self.owned_programs.clone()}
    /// How many programs `configure_instance_programs` would build now: the
    /// variants not owned yet, each once.
    pub fn instance_program_builds(&self,cascades:u32,lamps:bool)->u32{
        let mut new:Vec<String>=vec![];
        for(key,_)in &self.owned_programs{
            if let Some(variant)=crate::actor_resources::variant(key,cascades,lamps).or_else(||crate::effect_settings::key(key,cascades>0)){
                if !self.has_owned_program(&variant)&&!new.contains(&variant){new.push(variant);}
            }
        }
        u32::try_from(new.len()).unwrap_or(u32::MAX)
    }
    /// Catalog programs built so far and the longest such build (seconds).
    pub fn program_builds(&self)->(u32,f64){(self.builds,self.longest_build)}
    pub fn configure_instance_program(&mut self,key:&str,id:u32,cascades:u32,lamps:bool)->Result<(),String>{
        let variant=crate::actor_resources::variant(key,cascades,lamps).or_else(||crate::effect_settings::key(key,cascades>0));
        if let Some(key)=variant{
            let next=self.add_owned_program(&key)? as usize;
            while self.instance_programs.len()<=id as usize{self.instance_programs.push(self.instance_programs.len());}
            self.instance_programs[id as usize]=next;
        }
        Ok(())
    }
    // Retire attachments before the resource owner deletes their images.
    // Keep cache indices stable for unrelated retained framebuffers.
    pub fn forget_texture(&mut self,id:u32){
        for(color,depth,fb)in &mut self.framebuffers{
            if *color==Some(id)||*depth==Some(id){unsafe{
                self.gl.bind_framebuffer(glow::FRAMEBUFFER,Some(*fb));
                if *color==Some(id){self.gl.framebuffer_texture_2d(glow::FRAMEBUFFER,glow::COLOR_ATTACHMENT0,glow::TEXTURE_2D,None,0);*color=None;}
                if *depth==Some(id){self.gl.framebuffer_texture_2d(glow::FRAMEBUFFER,glow::DEPTH_ATTACHMENT,glow::TEXTURE_2D,None,0);*depth=None;}
            }}
        }
        self.textures[id as usize]=self.lamp_texture;self.state.reset();
    }
    pub fn set_far_map(&mut self, t: u32) {
        self.far_map = Some(self.textures[t as usize]);
    }

    // A program from three's final GLSL for one of its materials. attributes:
    // the locations three's own program gave each input, so a layout made
    // for three's matches.
    // Cold diagnostics expose catalog identity without lending program storage
    // or backend handles to the host transport.
    pub fn has_owned_program(&self,key:&str)->bool{self.owned_programs.iter().any(|(k,_)|k==key)}
    pub fn program_key(&self,id:usize)->Option<&str>{self.owned_programs.iter().find(|(_,p)|*p as usize==id).map(|(key,_)|key.as_str())}

    pub fn add_program(&mut self, kind: Kind, vs: &str, fs: &str, attributes: &[(String, u32)], material_uniforms: &[String]) -> Result<u32, String> {
        self.add_program_lamps(kind, vs, fs, attributes, material_uniforms, false)
    }

    // add_program, the lamps read from the lamp table (lamps: lamp lighting
    // is on and the program's pass gives each draw its lamps); a world
    // program's lamp inputs are then uniforms of its own (WORLD_LAMP_UNIFORMS,
    // after the material's).
    pub fn add_program_lamps(&mut self, kind: Kind, vs: &str, fs: &str, attributes: &[(String, u32)], material_uniforms: &[String], lamps: bool) -> Result<u32, String> {
        let _hitch = crate::hitch::span("program build");
        let gl = &self.gl;
        let world_lamps = lamps && kind == Kind::World && shader::reads_lamps(fs);
        let desktop = shader::desktop_glsl(gl.version().is_embedded, gl.supported_extensions().contains("GL_ARB_ES3_compatibility"));
        let packing = gl.supported_extensions().contains("GL_ARB_shading_language_packing");
        let (vs, fs) = shader::for_driver(vs, fs, kind, lamps, desktop, packing)?;
        unsafe {
            let program = gl.create_program()?;
            let mut shaders = vec![];
            // A driver under memory pressure can fail on the second
            // stage. Deleting a program only detaches its shaders.
            let discard = |attached: &[C::Shader]| {
                for &s in attached { gl.delete_shader(s); }
                gl.delete_program(program);
            };
            for (stage, src) in [(glow::VERTEX_SHADER, &vs), (glow::FRAGMENT_SHADER, &fs)] {
                let s = gl.create_shader(stage).inspect_err(|_| discard(&shaders))?;
                gl.shader_source(s, src);
                gl.compile_shader(s);
                if !gl.get_shader_compile_status(s) {
                    let log = gl.get_shader_info_log(s);
                    gl.delete_shader(s);
                    discard(&shaders);
                    return Err(shader::refusal(stage == glow::VERTEX_SHADER, &log, src));
                }
                if let Some(notes) = self.driver_notes.as_mut() {
                    let log = gl.get_shader_info_log(s);
                    if !log.trim().is_empty() {
                        notes.push(format!("{} shader: {}", if stage == glow::VERTEX_SHADER { "vertex" } else { "fragment" }, log.trim()));
                    }
                }
                gl.attach_shader(program, s);
                shaders.push(s);
            }
            for (name, location) in attributes {
                gl.bind_attrib_location(program, *location, name);
            }
            gl.link_program(program);
            for s in shaders {
                gl.detach_shader(program, s);
                gl.delete_shader(s);
            }
            if !gl.get_program_link_status(program) {
                let log = gl.get_program_info_log(program);
                gl.delete_program(program);
                return Err(format!("link: {log}"));
            }
            if let Some(notes) = self.driver_notes.as_mut() {
                let log = gl.get_program_info_log(program);
                if !log.trim().is_empty() {
                    notes.push(format!("link: {}", log.trim()));
                }
            }
            if let Some(most) = self.fragment_units {
                // The samplers the linker kept that the fragment stage declares, an array
                // counted for each of its elements.
                let read: i32 = (0..gl.get_active_uniforms(program))
                    .filter_map(|index| gl.get_active_uniform(program, index))
                    .filter(|uniform| crate::driver::is_sampler(uniform.utype) && crate::driver::declares_sampler(&fs, uniform.name.trim_end_matches("[0]")))
                    .map(|uniform| uniform.size.max(1))
                    .sum();
                if read > most {
                    gl.delete_program(program);
                    return Err(format!("link: the fragment shader reads {read} textures and this driver takes {most}"));
                }
            }
            if let Some(block) = gl.get_uniform_block_index(program, "BfeFrame") {
                gl.uniform_block_binding(program, block, 0);
            }
            let receiver = gl.get_uniform_block_index(program, "BfeShadow");
            if let Some(block) = receiver {
                gl.uniform_block_binding(program, block, SHADOW_BINDING);
            }
            if let Some(block) = gl.get_uniform_block_index(program, "BfeLight2") {
                gl.uniform_block_binding(program, block, LIGHT2_BINDING);
            }
            gl.use_program(Some(program));
            for (name, unit) in SAMPLERS {
                if let Some(l) = gl.get_uniform_location(program, name) {
                    gl.uniform_1_i32(Some(&l), *unit as i32);
                }
            }
            // A shadow receiver's cascade maps, each on its own unit.
            if receiver.is_some() {
                for i in 0..4 {
                    if let Some(l) = gl.get_uniform_location(program, &format!("cascadeMaps[{i}]")) {
                        gl.uniform_1_i32(Some(&l), (UNIT_CASCADES + i) as i32);
                    }
                }
                // A 2005 baked surface's moving-caster maps, all in one atlas.
                if let Some(l) = gl.get_uniform_location(program, "unitAtlas") {
                    gl.uniform_1_i32(Some(&l), UNIT_UNIT_SHADOWS as i32);
                }
            }
            let mut uniforms: Vec<_> = material_uniforms.iter().map(|n| (n.clone(), gl.get_uniform_location(program, n), None)).collect();
            if world_lamps {
                uniforms.extend(WORLD_LAMP_UNIFORMS.iter().map(|n| (n.to_string(), gl.get_uniform_location(program, n), None)));
            }
            let p = Program {
                program, uniforms, depth_clamp: false, material_owners: std::cell::Cell::new(0),
                zero_lights: gl.get_uniform_location(program, "zeroLights"),
                zero_light_count: gl.get_uniform_location(program, "zeroLightCount"),
                instance_base: gl.get_uniform_location(program, "bfeInstanceBase"),
                lights: vec![], light_count: -1,
            };
            gl.use_program(None);
            self.programs.push(p);
        }
        Ok((self.programs.len() - 1) as u32)
    }

    pub fn add_geometry(&mut self) -> u32 {
        unsafe {
            let vao = self.gl.create_vertex_array().unwrap();
            self.geometries.push(Geometry { vao, buffers: vec![], index_type: glow::UNSIGNED_INT, index_bytes: 4, index_count: 0, groups: vec![], primitive: glow::TRIANGLES, first: 0, indexed: true, line_width: 1.0, short: false });
        }
        (self.geometries.len() - 1) as u32
    }

    // Static descriptor settings can activate a different attribute layout.
    // Reuse its logical geometry id while replacing only GPU storage; repeated
    // preset changes must not accumulate obsolete VAOs or vertex buffers.
    pub fn reset_geometry(&mut self, id:u32)->Result<(),String> {
        let Some(geometry)=self.geometries.get_mut(id as usize) else {return Err("unknown static geometry".into());};
        let vao=unsafe {self.gl.create_vertex_array()?};
        unsafe {
            for buffer in geometry.buffers.drain(..) {self.gl.delete_buffer(buffer);}
            self.gl.delete_vertex_array(geometry.vao);
        }
        geometry.vao=vao;geometry.groups.clear();geometry.index_count=0;geometry.short=false;
        self.state.reset();
        Ok(())
    }

    // Line and helper geometry shares the retained VAO/buffer owner. Mesh
    // geometries retain their indexed-triangle default.
    // A native dynamic descriptor retains its allocated index storage while
    // changing the admitted draw prefix, as CrowdShadows.pack formerly did.
    pub fn geometry_count(&mut self, id: u32, count: usize) {
        if let Some(g) = self.geometries.get_mut(id as usize) {
            g.set_index_count(count);
        }
    }

    pub fn geometry_primitive(&mut self, g: u32, mode: u32, first: i32, indexed: bool, width: f32) {
        let geo = &mut self.geometries[g as usize];
        geo.primitive = mode;
        geo.first = first;
        geo.indexed = indexed;
        geo.line_width = width;
    }

    // A vertex buffer of the geometry (one attribute's, or several
    // interleaved); its slot for geometry_pointer.
    pub fn geometry_buffer(&mut self, g: u32, data: &[u8]) -> u32 {
        let gl = &self.gl;
        let geo = &mut self.geometries[g as usize];
        unsafe {
            let b = gl.create_buffer().unwrap();
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(b));
            if !buffer_upload(gl, glow::ARRAY_BUFFER, data) { geo.short = true; }
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            geo.buffers.push(b);
        }
        (geo.buffers.len() - 1) as u32
    }

    #[allow(clippy::too_many_arguments)]
    pub fn geometry_pointer(&mut self, g: u32, buffer: u32, location: u32, size: i32, ty: u32, normalized: bool, stride: i32, offset: i32) {
        let gl = &self.gl;
        let geo = &self.geometries[g as usize];
        unsafe {
            gl.bind_vertex_array(Some(geo.vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(geo.buffers[buffer as usize]));
            gl.enable_vertex_attrib_array(location);
            gl.vertex_attrib_pointer_f32(location, size, ty, normalized, stride, offset);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
    }

    /// Bind a vertex stream owned by another geometry. Each material range
    /// owns its VAO and index buffer; the mesh retains its vertex buffer.
    #[allow(clippy::too_many_arguments)]
    pub fn geometry_pointer_from(&self, target: u32, source: u32, buffer: usize, location: u32,
        size: i32, ty: u32, normalized: bool, stride: i32, offset: i32) {
        let gl = &self.gl;
        unsafe {
            gl.bind_vertex_array(Some(self.geometries[target as usize].vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.geometries[source as usize].buffers[buffer]));
            gl.enable_vertex_attrib_array(location);
            gl.vertex_attrib_pointer_f32(location, size, ty, normalized, stride, offset);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
    }

    pub fn geometry_index(&mut self, g: u32, data: &[u8], ty: u32) {
        let gl = &self.gl;
        let geo = &mut self.geometries[g as usize];
        unsafe {
            gl.bind_vertex_array(Some(geo.vao));
            let b = gl.create_buffer().unwrap();
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(b));
            if !buffer_upload(gl, glow::ELEMENT_ARRAY_BUFFER, data) { geo.short = true; }
            gl.bind_vertex_array(None);
            geo.buffers.push(b);
        }
        geo.index_type = ty;
        geo.index_bytes = if ty == glow::UNSIGNED_SHORT { 2 } else { 4 };
        geo.index_count = if geo.short { 0 } else { data.len() as i32 / geo.index_bytes };
    }

    // A geometry's vertex buffer (its slot) or index given new contents, for
    // a geometry the client rewrites (the crowd's shadow mesh as its soldiers
    // come and go). Its layout stays as made.
    pub fn geometry_buffer_data(&mut self, g: u32, slot: u32, data: &[u8]) {
        let gl = &self.gl;
        let geo = &self.geometries[g as usize];
        unsafe {
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(geo.buffers[slot as usize]));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, data, glow::DYNAMIC_DRAW);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
        self.stats.gl_calls += 4;
    }

    // The index's (the last buffer) new contents; its count follows.
    pub fn geometry_index_data(&mut self, g: u32, data: &[u8]) {
        let gl = &self.gl;
        let geo = &mut self.geometries[g as usize];
        let Some(&index) = geo.buffers.last() else { return };
        unsafe {
            gl.bind_vertex_array(Some(geo.vao));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(index));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, data, glow::DYNAMIC_DRAW);
            gl.bind_vertex_array(None);
        }
        let count = (data.len() as i32 / geo.index_bytes).max(0) as usize;
        geo.set_index_count(count);
        self.stats.gl_calls += 4;
    }

    // Part of a geometry's vertex buffer (its slot) or index given new
    // contents at a byte offset, as three sends an attribute's update ranges
    // (bufferSubData: the buffer keeps its size and its other contents).
    pub fn geometry_buffer_sub_data(&mut self, g: u32, slot: u32, offset: i32, data: &[u8]) {
        let gl = &self.gl;
        let geo = &self.geometries[g as usize];
        unsafe {
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(geo.buffers[slot as usize]));
            gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, offset, data);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
        self.stats.gl_calls += 4;
    }

    pub fn geometry_index_sub_data(&mut self, g: u32, offset: i32, data: &[u8]) {
        let gl = &self.gl;
        let geo = &self.geometries[g as usize];
        let Some(&index) = geo.buffers.last() else { return };
        unsafe {
            gl.bind_vertex_array(Some(geo.vao));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(index));
            gl.buffer_sub_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, offset, data);
            gl.bind_vertex_array(None);
        }
        self.stats.gl_calls += 4;
    }

    pub fn geometry_group(&mut self, g: u32, start: i32, count: i32) {
        self.geometries[g as usize].groups.push((start, count));
    }

    // A phase's start: its stats from zero, nothing known of the GL state.
    // Only explicit diagnostics reads these retained allocation counts.
    pub fn texture_bytes(&self) -> u64 {
        let rows=(self.lamps.len()/4).div_ceil(LAMP_TABLE_WIDTH).max(1);
        (if self.lamps.is_empty(){1}else{LAMP_TABLE_WIDTH*rows}) as u64*16
    }
    pub fn program_count(&self)->usize {self.programs.len()}
    pub fn geometry_total(&self)->usize {self.geometries.len()}
    pub fn begin_phase(&mut self) {
        self.stats = Stats::default();
        self.state.reset();
    }

    // A view's frame block: the client's values (input[0..FRAME_FLOATS]) as
    // three uploads them (f32), into the view's buffer, bound where every
    // program's BfeFrame reads (binding 0).
    pub fn upload_frame(&mut self, view: usize) {
        for i in 0..FRAME_FLOATS {
            self.frame[i] = self.input[i] as f32;
        }
        self.upload_frame_block(view);
        if self.light2_active {
            self.bind_light2();
        }
    }

    // Effect warm-up has a camera before the first view is published. It uses
    // the same storage and binding as a real frame without changing its inputs.
    pub(crate) fn upload_frame_block(&mut self, view: usize) {
        let ubo = self.frame_ubos[view];
        unsafe {
            self.gl.bind_buffer(glow::UNIFORM_BUFFER, Some(ubo));
            self.gl.buffer_sub_data_u8_slice(glow::UNIFORM_BUFFER, 0, bytes(&self.frame));
            self.gl.bind_buffer_base(glow::UNIFORM_BUFFER, 0, Some(ubo));
        }
        self.stats.gl_calls += 3;
    }

    pub fn set_light2(&mut self, values: &[f64]) {
        let n = values.len().min(LIGHT2_FLOATS);
        self.light2_input[..n].copy_from_slice(&values[..n]);
        if n < LIGHT2_FLOATS {
            self.light2_input[n..].fill(0.0);
        }
        self.light2_active = true;
        self.light2_dirty = true;
    }

    pub fn bind_light2(&mut self) {
        if !self.light2_active {
            return;
        }
        if self.light2_dirty {
            for i in 0..LIGHT2_FLOATS {
                self.light2[i] = self.light2_input[i] as f32;
            }
            unsafe {
                self.gl.bind_buffer(glow::UNIFORM_BUFFER, Some(self.light2_ubo));
                self.gl.buffer_sub_data_u8_slice(glow::UNIFORM_BUFFER, 0, bytes(&self.light2));
            }
            self.stats.gl_calls += 2;
            self.light2_dirty = false;
        }
        unsafe { self.gl.bind_buffer_base(glow::UNIFORM_BUFFER, LIGHT2_BINDING, Some(self.light2_ubo)) };
        self.stats.gl_calls += 1;
        // The 2005 baked surfaces declare the shadow block whether shadows are
        // on or not (they read it only while bfeLightMeta.w says the moving
        // casters' maps are live): it is always backed by its buffer.
        if !self.shadows() {
            self.bind_shadow();
        }
    }

    // The camera and light count of the frame block's values in `input`.
    pub fn camera(&self) -> Camera {
        let input = &self.input;
        let mut projection = [0.0; 16];
        let mut view = [0.0; 16];
        projection.copy_from_slice(&input[0..16]);
        view.copy_from_slice(&input[16..32]);
        let frustum = Frustum::from_matrix(&math::mul(&projection, &view));
        Camera { view, frustum, light_count: (input[FRAME_LIGHT_COUNT] as usize).min(MAX_LIGHTS) }
    }

    // The opaque passes' native baseline: depth tested
    // (less or equal; each draw says whether it writes), no blending, polygon
    // offset or stencil, every channel written, counter-clockwise front faces.
    pub fn opaque(&mut self) {
        let (gl, state, stats) = (&self.gl, &mut self.state, &mut self.stats);
        state.depth_test(gl, stats, true);
        state.depth_func(gl, stats, glow::LEQUAL);
        state.blend(gl, stats, false);
        unsafe {
            gl.disable(glow::POLYGON_OFFSET_FILL);
            gl.disable(glow::STENCIL_TEST);
        }
        stats.gl_calls += 2;
        state.color_mask(gl, stats, [true; 4]);
        state.front_face(gl, stats, glow::CCW);
    }

    // The far scene's image on its unit, for the programs that read it (farMap).
    pub fn bind_far_map(&mut self) {
        self.state.bind_texture(&self.gl, &mut self.stats, UNIT_FAR, self.far_map);
    }

    // Two views' frame block buffers swapped: a phase that draws one view's
    // passes for another camera (renderer.rs mirror_frame) uploads into a
    // buffer of its own, not one the frame's draws may still be reading.
    pub fn swap_views(&mut self, a: usize, b: usize) {
        self.frame_ubos.swap(a, b);
    }

    // A view's frame block as last uploaded, bound again where the programs
    // read it (a phase drawn later in the same frame).
    pub fn bind_frame(&mut self, view: usize) {
        unsafe { self.gl.bind_buffer_base(glow::UNIFORM_BUFFER, 0, Some(self.frame_ubos[view])) };
        self.stats.gl_calls += 1;
    }

    // The cascades' depth maps (registered textures, cascade order) the
    // shadow receivers read; none while shadows are off.
    pub fn set_shadow_maps(&mut self, ids: &[u32]) {
        self.shadow_maps = ids.iter().filter_map(|&i| self.textures.get(i as usize).copied()).collect();
    }

    // The 2005 moving casters' depth atlas (a cell for each of the nearest
    // UNIT_SHADOW_MAPS cascades), bound with the cascades' maps for the baked
    // surfaces that take only their shadows.
    pub fn set_unit_maps(&mut self, ids: &[u32]) {
        self.unit_maps = ids.iter().take(1).filter_map(|&i| self.textures.get(i as usize).copied()).collect();
    }

    // Whether the frame has shadows for its receivers.
    pub fn shadows(&self) -> bool {
        !self.shadow_maps.is_empty()
    }

    // The shadow block as the client wrote it (f32, as three uploads its
    // uniforms), sent and bound where the receivers read it, and the
    // cascades' maps on their units. Nothing while shadows are off.
    pub fn upload_shadow(&mut self) {
        if !self.shadows() {
            return;
        }
        for i in 0..SHADOW_FLOATS {
            self.shadow[i] = self.shadow_input[i] as f32;
        }
        unsafe {
            self.gl.bind_buffer(glow::UNIFORM_BUFFER, Some(self.shadow_ubo));
            self.gl.buffer_sub_data_u8_slice(glow::UNIFORM_BUFFER, 0, bytes(&self.shadow));
        }
        self.stats.gl_calls += 2;
        self.bind_shadow();
    }

    // The shadow block and maps bound again (a phase drawn later in the frame).
    pub fn bind_shadow(&mut self) {
        if !self.shadows() && !self.light2_active {
            return;
        }
        unsafe { self.gl.bind_buffer_base(glow::UNIFORM_BUFFER, SHADOW_BINDING, Some(self.shadow_ubo)) };
        self.stats.gl_calls += 1;
        for i in 0..self.shadow_maps.len() {
            let t = self.shadow_maps[i];
            self.state.bind_texture(&self.gl, &mut self.stats, UNIT_CASCADES + i as u32, Some(t));
        }
        for i in 0..self.unit_maps.len() {
            let t = self.unit_maps[i];
            self.state.bind_texture(&self.gl, &mut self.stats, UNIT_UNIT_SHADOWS + i as u32, Some(t));
        }
    }

    // The lamp table's sources (eight floats each: position, radius, colour,
    // pad), sent at the next phase's bind_lamps.
    pub fn set_lamps(&mut self, data: &[f32]) {
        self.lamps.clear();
        self.lamps.extend_from_slice(data);
        self.lamps_dirty = true;
    }

    // The lamp table on its unit (sent first when it changed), for the
    // programs that read lamps from it. Nothing while there are none.
    pub fn bind_lamps(&mut self) {
        if self.lamps.is_empty() {
            return;
        }
        let texture = self.lamp_texture;
        self.state.bind_texture(&self.gl, &mut self.stats, UNIT_LAMPS, Some(texture));
        if self.lamps_dirty {
            // Two texels a source, rows of LAMP_TABLE_WIDTH texels.
            let texels = self.lamps.len() / 4;
            let rows = texels.div_ceil(LAMP_TABLE_WIDTH).max(1);
            let mut data = vec![0.0f32; rows * LAMP_TABLE_WIDTH * 4];
            data[..self.lamps.len()].copy_from_slice(&self.lamps);
            unsafe {
                // Three's last image upload may have flipped rows. The lamp
                // table is addressed by source index, so keep its row order.

                self.gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
                self.gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA32F as i32, LAMP_TABLE_WIDTH as i32, rows as i32, 0, glow::RGBA, glow::FLOAT,
                    glow::PixelUnpackData::Slice(Some(bytes(&data))));
            }
            self.stats.gl_calls += 4;
            self.lamps_dirty = false;
        }
    }

    // Retained auxiliary attachments over registered colour/depth textures.
    // GpuResources owns ordinary frame targets; journal replay reconstructs
    // these attachments with their draw owner. Depth-only targets write no colour.
    pub fn framebuffer(&mut self, color: Option<u32>, depth: Option<u32>) -> Result<u32, String> {
        if let Some(i) = self.framebuffers.iter().position(|f| f.0 == color && f.1 == depth) {
            return Ok(i as u32);
        }
        let fb = self.make_framebuffer(color, depth)?;
        self.framebuffers.push((color, depth, fb));
        Ok((self.framebuffers.len() - 1) as u32)
    }

    // Storage replacement uses the same attachment rules as first creation.
    // Delete the obsolete FBO only once its replacement is complete, so failed
    // GPU allocation cannot leave a live cache row pointing at a deleted name.
    fn make_framebuffer(&mut self, color: Option<u32>, depth: Option<u32>) -> Result<C::Framebuffer, String> {
        let gl = &self.gl;
        let texture = |id: Option<u32>| id.and_then(|i| self.textures.get(i as usize).copied());
        unsafe {
            let fb = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fb));
            if let Some(t) = texture(color) {
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(t), 0);
            } else {
                gl.draw_buffers(&[glow::NONE]);
                gl.read_buffer(glow::NONE);
            }
            if let Some(t) = texture(depth) {
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::DEPTH_ATTACHMENT, glow::TEXTURE_2D, Some(t), 0);
            }
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            gl.bind_framebuffer(glow::FRAMEBUFFER, self.canvas_framebuffer);
            self.stats.gl_calls += 6;
            if status != glow::FRAMEBUFFER_COMPLETE {
                gl.delete_framebuffer(fb);
                return Err(format!("framebuffer incomplete: 0x{status:x}"));
            }
            Ok(fb)
        }
    }

    // One of the renderer's framebuffers (None: the canvas's) on a target.
    pub fn bind_framebuffer(&mut self, target: u32, framebuffer: Option<u32>) {
        let fb = framebuffer.map(|i| self.framebuffers[i as usize].2);
        let fb = fb.or(self.canvas_framebuffer);
        unsafe { self.gl.bind_framebuffer(target, fb) };
        self.stats.gl_calls += 1;
    }

    // The depth of one of the renderer's framebuffers into another's, each
    // width x height, as graphics.js copyDepth blits a cascade's cache into
    // its live map (nearest). Leaves both bound (read, draw).
    pub fn blit_depth(&mut self, from: u32, to: u32, width: i32, height: i32) {
        self.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(from));
        self.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(to));
        unsafe { self.gl.blit_framebuffer(0, 0, width, height, 0, 0, width, height, glow::DEPTH_BUFFER_BIT, glow::NEAREST) };
        self.stats.gl_calls += 1;
    }

    // Native passes retain GL state and report deferred faults here.
    pub fn fail(&mut self, error: String) { self.fault.get_or_insert(error); }

    pub fn end_phase(&mut self) -> Result<Stats, String> {
        match self.fault.take() { Some(error) => Err(error), None => Ok(self.stats) }
    }
}

// Native motion draws need only remember the four owned shader families.
// A full set may repeat a uniform update; it must never allocate or refuse
// a draw when a diagnostic registers additional program variants.
pub(crate) struct NativeProgramSet { values: [usize; 4], len: usize }
impl NativeProgramSet {
    pub fn new() -> Self { Self { values: [0; 4], len: 0 } }
    pub fn contains(&self, value: &usize) -> bool { self.values[..self.len].contains(value) }
    pub fn push(&mut self, value: usize) { if self.len < self.values.len() { self.values[self.len] = value; self.len += 1; } }
}

// Native cold descriptor admission resolves slots without exposing program
// storage or GL reflection to the host. Browser admission stays internal.
impl<C: HasContext,M: MultiDraw> Core<C,M> {
    pub fn native_texture_count(&self)->usize {self.textures.len()}
    pub fn native_uniform_slot(&self,program:u32,name:&str)->Option<usize>{self.programs.get(program as usize)?.uniforms.iter().position(|(n,_,_)|n==name)}
}

// The renderer's GL objects go with it: programs, geometry (vertex arrays and buffers), uniform
// buffers, its framebuffers, the lamp table and what the passes held. Textures registered with
// add_texture belong to the resource owner (GpuResources), which deletes them itself.
impl<C: HasContext, M: MultiDraw> Drop for Core<C, M> {
    fn drop(&mut self) {
        fn unique<T: Ord>(mut v: Vec<T>) -> Vec<T> { v.sort(); v.dedup(); v }
        let mut buffers: Vec<C::Buffer> = self.frame_ubos.to_vec();
        buffers.push(self.shadow_ubo);
        buffers.push(self.light2_ubo);
        let mut arrays = Vec::new();
        let mut textures = vec![self.lamp_texture];
        let mut framebuffers: Vec<C::Framebuffer> = self.framebuffers.iter().map(|f| f.2).collect();
        for g in &self.geometries {
            arrays.push(g.vao);
            buffers.extend(&g.buffers);
        }
        for held in self.held.get_mut().drain(..) {
            match held {
                Held::Buffer(b) => buffers.push(b),
                Held::VertexArray(v) => arrays.push(v),
                Held::Texture(t) => textures.push(t),
                Held::Framebuffer(f) => framebuffers.push(f),
            }
        }
        let programs = unique(self.programs.iter().map(|p| p.program).collect());
        let gl = &self.gl;
        self.profile.release_queries(gl);
        // SAFETY: every name below was created on this context by this renderer and is deleted once.
        unsafe {
            gl.bind_vertex_array(None);
            // A shell or loading screen may own the current program.
            if !programs.is_empty()
                && gl.get_parameter_program(glow::CURRENT_PROGRAM).is_some_and(|p| programs.binary_search(&p).is_ok())
            {
                gl.use_program(None);
            }
            for p in programs { gl.delete_program(p); }
            for v in unique(arrays) { gl.delete_vertex_array(v); }
            for b in unique(buffers) { gl.delete_buffer(b); }
            for f in unique(framebuffers) { gl.delete_framebuffer(f); }
            for t in unique(textures) { gl.delete_texture(t); }
        }
    }
}

#[cfg(test)]
mod teardown_tests {
    use super::*;
    use std::{cell::RefCell, collections::HashSet, ffi::c_void};
    // A device that only hands out and takes back names.
    #[derive(Default)]
    struct Device { next: u32, live: HashSet<u32>, double: usize }
    thread_local! { static DEVICE: RefCell<Device> = RefCell::default(); }
    struct NoMulti;
    impl MultiDraw for NoMulti { fn multi_draw(&self, _: u32, _: &mut [i32], _: u32, _: &mut [i32]) {} }
    unsafe extern "system" fn gen(n: i32, out: *mut u32) {
        DEVICE.with_borrow_mut(|d| for i in 0..n as usize {
            d.next += 1;
            d.live.insert(d.next);
            // SAFETY: glGen* hands over exactly n writable names.
            unsafe { *out.add(i) = d.next };
        });
    }
    unsafe extern "system" fn del(n: i32, names: *const u32) {
        DEVICE.with_borrow_mut(|d| for i in 0..n as usize {
            // SAFETY: glDelete* lends exactly n names for the call.
            if !d.live.remove(&unsafe { *names.add(i) }) { d.double += 1; }
        });
    }
    unsafe extern "system" fn string(_: u32) -> *const u8 { c"3.3 synthetic".as_ptr().cast() }
    unsafe extern "system" fn integer(_: u32, out: *mut i32) { unsafe { *out = 0 } }
    unsafe extern "system" fn bind2(_: u32, _: u32) {}
    unsafe extern "system" fn bind1(_: u32) {}
    unsafe extern "system" fn data(_: u32, _: isize, _: *const c_void, _: u32) {}
    unsafe extern "system" fn size(_: u32, what: u32, out: *mut i32) {
        unsafe { *out = if what == glow::COMPILE_STATUS { 1 } else { 16 } }
    }
    extern "system" fn program() -> u32 {
        DEVICE.with_borrow_mut(|d| {
            d.next += 1;
            d.live.insert(d.next);
            d.next
        })
    }
    extern "system" fn shader(stage: u32) -> u32 {
        if stage == glow::FRAGMENT_SHADER { 0 } else { program() }
    }
    extern "system" fn source(_: u32, _: i32, _: *const *const std::ffi::c_char, _: *const i32) {}
    extern "system" fn delete(name: u32) {
        DEVICE.with_borrow_mut(|d| if !d.live.remove(&name) { d.double += 1 });
    }
    unsafe extern "system" fn image(_: u32, _: i32, _: i32, _: i32, _: i32, _: i32, _: u32, _: u32, _: *const c_void) {}
    unsafe extern "system" fn parameter(_: u32, _: u32, _: i32) {}

    fn synthetic_gl() -> glow::Context {
        // SAFETY: each address has the signature glow expects; only this thread calls them.
        unsafe {
            glow::Context::from_loader_function(|name| match name {
                "glGetString" => string as *const c_void,
                "glGetIntegerv" => integer as *const c_void,
                "glGenBuffers" | "glGenTextures" | "glGenVertexArrays" | "glGenFramebuffers" | "glGenQueries" => gen as *const c_void,
                "glDeleteBuffers" | "glDeleteTextures" | "glDeleteVertexArrays" | "glDeleteFramebuffers" | "glDeleteQueries" => del as *const c_void,
                "glBindBuffer" | "glBindTexture" | "glQueryCounter" | "glAttachShader" => bind2 as *const c_void,
                "glBindVertexArray" | "glUseProgram" | "glCompileShader" => bind1 as *const c_void,
                "glCreateProgram" => program as *const c_void,
                "glCreateShader" => shader as *const c_void,
                "glShaderSource" => source as *const c_void,
                "glDeleteShader" | "glDeleteProgram" => delete as *const c_void,
                "glBufferData" => data as *const c_void,
                "glGetBufferParameteriv" | "glGetShaderiv" => size as *const c_void,
                "glTexImage2D" => image as *const c_void,
                "glTexParameteri" => parameter as *const c_void,
                _ => std::ptr::null(),
            })
        }
    }

    #[test]
    fn dropping_the_renderer_deletes_every_object_it_made() {
        let mut core = Core::new(synthetic_gl(), NoMulti, 4, 4);
        let g = core.add_geometry();
        core.geometry_buffer(g, &[0; 16]);
        let buffer = unsafe { core.gl.create_buffer().unwrap() };
        core.hold_buffer(buffer);
        let replaced = unsafe { core.gl.create_buffer().unwrap() };
        core.hold_buffer(replaced);
        core.release_buffer(replaced);
        let texture = unsafe { core.gl.create_texture().unwrap() };
        core.hold_texture(texture);
        assert!(DEVICE.with_borrow(|d| d.live.len()) >= 6);
        drop(core);
        DEVICE.with_borrow(|d| {
            assert!(d.live.is_empty(), "still alive: {:?}", d.live);
            assert_eq!(d.double, 0);
        });
    }

    #[test]
    fn refusing_a_fragment_stage_releases_the_program_and_vertex_stage() {
        let mut core = Core::new(synthetic_gl(), NoMulti, 4, 4);
        let initial = DEVICE.with_borrow(|d| d.live.len());
        for _ in 0..3 {
            let before = DEVICE.with_borrow(|d| d.next);
            assert!(core.add_program(Kind::Plain, "void main() {}", "void main() {}", &[], &[]).is_err());
            DEVICE.with_borrow(|d| {
                assert_eq!(d.next, before + 2);
                assert_eq!(d.live.len(), initial);
                assert_eq!(d.double, 0);
            });
        }
    }

    #[test]
    fn an_interrupted_frame_releases_both_in_flight_and_pending_timer_queries() {
        let mut core = Core::new(synthetic_gl(), NoMulti, 4, 4);
        let initial = DEVICE.with_borrow(|d| d.live.len());
        core.profile.enabled = true;
        core.profile.gpu_supported = true;
        let pass = core.profile.begin(&core.gl);
        core.profile.end(&core.gl, "completed pass", pass);
        let _interrupted = core.profile.begin_frame(&core.gl);
        assert_eq!(DEVICE.with_borrow(|d| d.live.len()), initial + 4);
        drop(core);
        DEVICE.with_borrow(|d| {
            assert!(d.live.is_empty(), "outstanding names: {:?}", d.live);
            assert_eq!(d.double, 0);
        });
    }

    #[test]
    fn geometry_count_updates_a_single_whole_mesh_group_for_reused_draws() {
        let mut core = Core::new(synthetic_gl(), NoMulti, 4, 4);

        // A pooled dynamic geometry registered with one capacity group shrinks
        // and grows its drawn range when smaller or larger meshes reuse it.
        let pooled = core.add_geometry();
        core.geometry_group(pooled, 0, 120);
        core.geometry_count(pooled, 36);
        assert_eq!(core.geometries[pooled as usize].draw_range(0, true), (0, 36));
        assert_eq!(core.geometries[pooled as usize].draw_range(0, false), (0, 36));
        core.geometry_count(pooled, 90);
        assert_eq!(core.geometries[pooled as usize].draw_range(0, true), (0, 90));

        // A group-less dynamic geometry also draws its active index count.
        let ungrouped = core.add_geometry();
        core.geometry_count(ungrouped, 24);
        assert_eq!(core.geometries[ungrouped as usize].draw_range(0, true), (0, 24));

        // A multi-group static mesh retains its individual material ranges.
        let static_mesh = core.add_geometry();
        core.geometry_group(static_mesh, 0, 30);
        core.geometry_group(static_mesh, 30, 60);
        core.geometry_count(static_mesh, 90);
        assert_eq!(core.geometries[static_mesh as usize].draw_range(0, true), (0, 30));
        assert_eq!(core.geometries[static_mesh as usize].draw_range(1, true), (30, 60));
    }
}
