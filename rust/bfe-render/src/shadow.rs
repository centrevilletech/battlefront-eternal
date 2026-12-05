// The sun's shadow cascades, drawn by the renderer in place of three's shadow
// pass: graphics.js draws each cascade's static cache the frame its window
// lands and, every frame (the last cascade every other one), its live map:
// the cache's depth copied in, then the moving casters over it. For each such
// pass the client walks the scene as three's shadow pass walks it
// and writes a draw a caster: three's program for
// its depth material, used as three compiled it (Kind::Plain: every uniform
// the client's), its geometry and the range three would draw, the side its
// material casts with, whether its matrix mirrors, its uniforms' values.
//
// The pass draws into a framebuffer of its own over the map's depth texture
// (three's shadow target; receivers read only its depth), cleared to the far
// plane or given the cache's depth, in three's shadow state: no blending,
// depth tested and written, no colour, the draw's culling.
use crate::core::{Core, MultiDraw, PASS_SHADOW};
use crate::post::{set_uniform, UNIFORM};
use glow::HasContext;
use std::collections::HashMap;
use std::marker::PhantomData;

// The pass's values (f64): the depth texture drawn into, the one copied from
// first (below 0: none, the map is cleared), the map's size (square), how many
// draws, a second depth texture plus one (0: none) that takes the same moving
// casters again over a cleared cell (the 2005 game's unit shadows, which its
// baked surfaces receive without the world's own baked shade) and that cell
// of it (an atlas two cells wide, each cell the map's size divided by
// UNIT_MAP_DIVISOR, numbered along its rows, the third half that), then the
// draws.
pub const S_TARGET: usize = 0;
pub const S_FROM: usize = 1;
pub const S_SIZE: usize = 2;
pub const S_DRAWS: usize = 3;
pub const S_UNIT: usize = 4;
pub const S_UNIT_CELL: usize = 5;
pub const S_FIRST: usize = 6;
// A unit map is its cascade map's size divided by this: soldiers and vehicles are all it holds, so half
// the texels keep their shadows sharp at a quarter of the fill (a Space battle's large ships cost the most).
pub const UNIT_MAP_DIVISOR: usize = 2;

// The unit atlas: the first two cells side by side, `size` texels square
// (the cascade map's size divided by UNIT_MAP_DIVISOR), and the third, for
// the farthest shadows, half that size in a row of its own below them, as
// the 2005 world and unit programs find them.
fn unit_cell_size(cell: f64, size: i32) -> i32 {
    if cell >= 2. { (size / 2).max(1) } else { size }
}
fn unit_cell_origin(cell: f64, size: i32) -> [i32; 2] {
    let cell = cell.max(0.) as i32;
    [(cell % 2) * size, (cell / 2) * size]
}

#[cfg(test)]
#[test]
fn unit_atlas_cells_run_two_to_a_row_and_the_third_is_half_size() {
    assert_eq!([0., 1., 2.].map(|c| unit_cell_origin(c, 1024)), [[0, 0], [1024, 0], [0, 1024]]);
    assert_eq!([0., 1., 2.].map(|c| unit_cell_size(c, 1024)), [1024, 1024, 512]);
}
// A draw: program, geometry, first index, how many (indices, or vertices
// for a geometry without an index), side (0 front faces, 1 back, 2 both),
// mirrored (1: its world matrix mirrors: front faces wind clockwise), how
// many uniforms, then the uniforms (post.rs set_uniform's layout).
pub const D_PROGRAM: usize = 0;
pub const D_GEOMETRY: usize = 1;
pub const D_START: usize = 2;
pub const D_COUNT: usize = 3;
pub const D_SIDE: usize = 4;
// Static commands use the side from their resource. Zero selects the full
// geometry, other values select a light region by its one-based slot.
pub const D_STATIC_REGION: usize = D_SIDE;
pub const D_MIRRORED: usize = 5;
pub const D_UNIFORMS: usize = 6;
pub const D_FIRST: usize = 7;
pub const MAX_UNIFORMS: usize = 8;
pub const DRAW: usize = D_FIRST + MAX_UNIFORMS * UNIFORM;
pub const MAX_DRAWS: usize = 256;
pub const INPUT_LEN: usize = S_FIRST + MAX_DRAWS * DRAW;

pub struct ShadowPass<C: HasContext> {
    gl: PhantomData<C>,
    pub input: Vec<f64>,
    command_limits: Option<[usize; 2]>,
    pub static_view: Vec<f64>,
    pub statics: crate::static_depth::Bank,
    pub copy_rect: Option<[i32; 4]>,
    // Matrices each program holds, by (program, slot) (post.rs set_uniform).
    matrices: HashMap<(usize, usize), [f32; 16]>,
    // The unit map's pass: a live pass's static commands (a moved cascade's,
    // drawn straight into its cleared live map) are not its to draw.
    unit_pass: bool,
    // The depth textures whose last cleared pass drew nothing: a cache among
    // them holds only the far plane, so a live pass clears its window
    // instead of copying it (a Space battle's caches, with no ground).
    empty: Vec<u32>,
}

impl<C: HasContext> ShadowPass<C> {
    pub fn new<M: MultiDraw>(_core: &mut Core<C, M>) -> ShadowPass<C> {
        ShadowPass { gl: PhantomData, command_limits: None, input: vec![0.0; INPUT_LEN], static_view: vec![0.;crate::static_layout::SHADOW_LENGTH], statics: crate::static_depth::Bank::default(), copy_rect: None, matrices: HashMap::new(), unit_pass: false, empty: Vec::new() }
    }

    // Content-sized native descriptor commands share the existing draw stream;
    // reserve their slots cold so a view never resizes either side's arrays.
    pub fn reserve_static(&mut self) {
        let count=MAX_DRAWS+(self.statics.sources.len()+2).min(crate::static_depth::MAX_RECORDS);
        self.input.resize(S_FIRST+count*DRAW,0.);
        self.matrices.reserve(64);
    }

    /// Native packets retain separate static and moving lists. Obtain their
    /// largest possible stores during scene or settings admission. Zeroed
    /// storage leaves unused pages untouched until a caster is published.
    pub fn admit_native_commands(&mut self, max_groups: usize) {
        // A live pass carries its moving casters, and on a frame its cascade
        // moved the static commands too (drawn ahead of them into the cleared
        // map in place of copying the freshly drawn cache whole).
        let statics = self.statics.records.len();
        let counts = [statics, statics + max_groups.min(crate::instances::MAX_RECORDS * 4)];
        self.command_limits = Some(counts);
        let needed = S_FIRST + counts[0].max(counts[1]) * DRAW;
        if self.input.len() < needed {
            let mut input = vec![0.; needed];
            input[..self.input.len()].copy_from_slice(&self.input);
            self.input = input;
        }
    }

    pub(crate) fn packet_size(&self, dynamic: bool) -> usize {
        self.command_limits.map_or(self.input.len(), |limits| S_FIRST + limits[usize::from(dynamic)] * DRAW) * 8
    }

    // One cascade pass, as the client wrote it, then its moving casters again
    // into the unit map when it names one (a live pass's draws are all moving
    // casters: the static ones go to the cache's pass).
    pub fn draw<M: MultiDraw>(&mut self, core: &mut Core<C, M>) -> Result<(), String> {
        let (unit, draws) = (self.input[S_UNIT], self.input[S_DRAWS]);
        self.draw_target(core)?;
        if unit >= 1.0 {
            self.input[S_TARGET] = unit - 1.0;
            self.input[S_FROM] = -1.0;
            self.input[S_DRAWS] = draws;
            self.input[S_UNIT] = 0.0;
            self.input[S_SIZE] = (self.input[S_SIZE] / UNIT_MAP_DIVISOR as f64).floor().max(1.0);
            self.unit_pass = true;
            let drawn = self.draw_target(core);
            self.unit_pass = false;
            drawn?;
        }
        Ok(())
    }

    fn draw_target<M: MultiDraw>(&mut self, core: &mut Core<C, M>) -> Result<(), String> {
        let v = &self.input;
        let target = v[S_TARGET];
        if target < 0.0 {
            return Ok(());
        }
        let size = v[S_SIZE] as i32;
        let fb = core.framebuffer(None, Some(target as u32))?;
        unsafe { core.gl.disable(glow::SCISSOR_TEST); }
        core.stats.gl_calls += 1;
        let cleared = v[S_FROM] < 0.0;
        let from_empty = !cleared && self.empty.contains(&(v[S_FROM] as u32));
        let drawn_before = core.stats.pass_draws[PASS_SHADOW];
        if !cleared && !from_empty {
            // copyDepth: the cache's depth in place of a clear.
            let from = core.framebuffer(None, Some(v[S_FROM] as u32))?;
            let timer = core.profile.begin(&core.gl);
            if let Some([x, y, w, h]) = self.copy_rect {
                if w > 0 && h > 0 {
                    core.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(from));
                    core.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(fb));
                    unsafe { core.gl.blit_framebuffer(x,y,x+w,y+h,x,y,x+w,y+h,glow::DEPTH_BUFFER_BIT,glow::NEAREST); }
                    core.stats.gl_calls += 1;
                }
            } else { core.blit_depth(from, fb, size, size); }
            core.profile.end(&core.gl, "shadow depth copy", timer);
            core.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        }
        core.bind_framebuffer(glow::FRAMEBUFFER, Some(fb));
        // A unit pass draws into its cell of the unit atlas and clears that
        // cell alone: the other cells hold the other cascades' casters.
        let [x, y] = if self.unit_pass { unit_cell_origin(v[S_UNIT_CELL], size) } else { [0, 0] };
        let size = if self.unit_pass { unit_cell_size(v[S_UNIT_CELL], size) } else { size };
        // The window a clear keeps to (none: the whole map). A live pass over
        // an empty cache (it holds only the far plane) clears the window the
        // copy would cover: the same depths.
        let window = if self.unit_pass { Some([x, y, size, size]) } else if from_empty { self.copy_rect } else { None };
        let clear = (cleared || from_empty) && window.is_none_or(|[_, _, w, h]| w > 0 && h > 0);
        let timer = from_empty.then(|| core.profile.begin(&core.gl));
        // Three's shadow state: no blending or scissor, depth tested (less or
        // equal) and written, no colour (the depth materials write none).
        {
            let (gl, state, stats) = (&core.gl, &mut core.state, &mut core.stats);
            unsafe {
                gl.viewport(x, y, size, size);
                gl.disable(glow::SCISSOR_TEST);
                gl.disable(glow::POLYGON_OFFSET_FILL);
                gl.disable(glow::STENCIL_TEST);
            }
            stats.gl_calls += 4;
            state.blend(gl, stats, false);
            state.depth_test(gl, stats, true);
            state.depth_func(gl, stats, glow::LEQUAL);
            state.depth_write(gl, stats, true);
            state.color_mask(gl, stats, [false; 4]);
            state.alpha_to_coverage(gl, stats, false);
            if clear {
                // three clears the map before it draws (renderer.clear()).
                unsafe {
                    if let Some([x, y, w, h]) = window {
                        gl.enable(glow::SCISSOR_TEST);
                        gl.scissor(x, y, w, h);
                    }
                    gl.clear_depth(1.0);
                    gl.clear(glow::DEPTH_BUFFER_BIT);
                    gl.disable(glow::SCISSOR_TEST);
                }
                stats.gl_calls += 3 + 2 * u32::from(window.is_some());
            }
        }
        if let Some(timer) = timer {
            core.profile.end(&core.gl, "shadow depth copy", timer);
        }
        let mut projection=[0.;16];projection.copy_from_slice(&self.static_view[..16]);
        let mut view=[0.;16];view.copy_from_slice(&self.static_view[16..32]);
        let static_frustum=crate::math::Frustum::from_matrix(&crate::math::mul(&projection,&view));
        let draws = (v[S_DRAWS] as usize).min((v.len()-S_FIRST)/DRAW);
        for d in 0..draws {
            let at = S_FIRST + d * DRAW;
            if self.input[at+D_PROGRAM]<0. {
                if self.unit_pass { continue; }
                self.statics.draw(core,&mut self.matrices,self.input[at+D_GEOMETRY] as usize,(self.input[at+D_STATIC_REGION] as usize).checked_sub(1),&self.static_view,&static_frustum);
                continue;
            }
            let (program, geometry) = (self.input[at + D_PROGRAM] as usize, self.input[at + D_GEOMETRY] as usize);
            let count = self.input[at + D_COUNT] as i32;
            if program >= core.programs.len() || geometry >= core.geometries.len() || count <= 0 {
                continue;
            }
            core.state.use_program(&core.gl, &mut core.stats, core.programs[program].program);
            let mut unit = 0;
            for k in 0..(self.input[at + D_UNIFORMS] as usize).min(MAX_UNIFORMS) {
                let u = at + D_FIRST + k * UNIFORM;
                let values: [f64; UNIFORM] = self.input[u..u + UNIFORM].try_into().unwrap();
                set_uniform(core, &mut self.matrices, program, &values, &mut unit);
            }
            let side = self.input[at + D_SIDE] as u32;
            let mirrored = self.input[at + D_MIRRORED] != 0.0;
            let start = self.input[at + D_START] as i32;
            let (gl, state, stats) = (&core.gl, &mut core.state, &mut core.stats);
            state.cull(gl, stats, side);
            state.front_face(gl, stats, if mirrored { glow::CW } else { glow::CCW });
            let g = &core.geometries[geometry];
            unsafe {
                gl.bind_vertex_array(Some(g.vao));
                if g.index_count > 0 {
                    gl.draw_elements(glow::TRIANGLES, count, g.index_type, start * g.index_bytes);
                } else {
                    gl.draw_arrays(glow::TRIANGLES, start, count);
                }
            }
            stats.gl_calls += 2;
            stats.pass_draws[PASS_SHADOW] += 1;
            core.profile.draw(count.max(0) as u64,1,1);
        }
        if cleared && !self.unit_pass {
            let target = target as u32;
            self.empty.retain(|&t| t != target);
            if core.stats.pass_draws[PASS_SHADOW] == drawn_before {
                self.empty.push(target);
            }
        }
        // Colour writes back on for whoever draws next (three resets its own).
        core.state.color_mask(&core.gl, &mut core.stats, [true; 4]);
        self.input[S_DRAWS] = 0.0;
        Ok(())
    }
}
