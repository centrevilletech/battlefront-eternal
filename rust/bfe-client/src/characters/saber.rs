//! Camera-facing blade strips and a tick-sampled ribbon at each authored emitter.
use super::{assets, emit, material_row, Bridge, Row};
use bfe_content_native::{
    geometry::{Geometry, Group},
    loader::{Blend, Material, MaterialKind},
};
use bfe_render::instances as draw;
use glow::HasContext;
use three::{Matrix4, Vector3};

// One ribbon per emitter. The pool is shared by all visible characters.
/// Classic 2005 motion trail duration: 0.12 s (~7.2 ticks at 60 Hz).
pub(super) const CLASSIC_TRAIL_LIFETIME: f64 = 0.12 * 60.;
/// Enhanced swing trail duration: 0.2 s, a longer sweep than the game's.
const ENHANCED_TRAIL_LIFETIME: f64 = 0.2 * 60.;
const SUBDIV: usize = 4;
const MAX_SAMPLES: usize = 16;
const SEGMENTS: usize = 48;
const HISTORY: usize = 48;
const WIDTH: usize = 32;
const HEIGHT: usize = 64;
const GLOW_TEX_SIZE: usize = 32;
pub(super) const MAX_RIBBONS: usize = 64;
/// Motion-part slots reserved per emitter (core blade, outer halo, swing ribbon).
pub(super) const EDGE_PARTS: usize = 3;
/// Default `LightSaberWidth` half-width (metres) when a melee class omits it.
pub(super) const DEFAULT_WIDTH: f64 = 0.08;
/// Tip half-width ratio relative to base half-width (`0.8 * LightSaberWidth`).
pub(super) const TIP_TAPER: f64 = 0.8;
/// Colored blade strip base extension into the hilt (`0.04 * length`).
pub(super) const BASE_EXTENSION: f64 = 0.04;
/// Outer glow strip base half-width factor (`(1.5 + shimmer) * LightSaberWidth`).
pub(super) const GLOW_WIDTH_BASE: f64 = 1.5;
/// The blade texture supplies the white core and coloured edge at unit gain.
pub(super) const BLADE_EMISSIVE: f64 = 1.0;
/// Brightness of the outer glow strip: white at a fifth of full strength (51 / 255).
pub(super) const GLOW_EMISSIVE: f64 = 51. / 255.;
/// Enhanced glow strip: the blade's own colour, about twice the Classic white's
/// strength; the strip keeps the game's width.
pub(super) const ENHANCED_GLOW_EMISSIVE: f64 = 0.45;
/// Index count of the 7-vertex cap-and-shaft blade mesh (5 triangles).
pub(super) const BLADE_INDICES: usize = 15;
/// Default global ignite and retract duration (seconds) when a melee class omits `TurnOnTime`.
pub(super) const DEFAULT_TURN_ON_TIME: f64 = 0.20;
/// Per-blade combo-state ignite and retract duration (seconds) for `TurnOffLightsaber` masks.
const STATE_RAMP: f64 = 0.10;
#[derive(Clone, Copy)]
pub(super) struct Emitter {
    pub socket: Matrix4,
    pub width: f64,
    pub length: f64,
}
pub(super) struct Edge {
    emitter: Emitter,
    turn_on_time: f64,
    blade: Row,
    glow: Row,
    glow_tinted: Row,
    trail_row: Row,
    trail: Option<u32>,
    // An enabled mod changed the blade's look: drawn as the game draws it.
    own: bool,
}
fn mesh(vertices: &[f32], indices: &[u32]) -> Result<Geometry, String> {
    let mut g = Geometry::model(
        &serde_json::json!({"vertexCount":vertices.len()/8,"vertexOffset":0,"indexOffset":0,"indexCount":indices.len()}),
        crate::session::bytes(vertices),
        crate::session::bytes(indices),
    )?;
    g.groups = vec![Group {
        first: 0,
        count: indices.len(),
        material: 0,
    }];
    Ok(g)
}
/// The shared swing-trail ribbon mesh at full segment capacity. Pooled
/// slots change their active index count on every swing; leave groups
/// empty so draws follow that count rather than the pool capacity, as
/// the character cloth pool does.
fn trail_geometry() -> Result<Geometry, String> {
    let indices: Vec<_> = (0..SEGMENTS as u32)
        .flat_map(|i| [0, 1, 2, 1, 3, 2].map(|n| 4 * i + n))
        .collect();
    let mut geometry = mesh(&[0.; 4 * 8 * SEGMENTS], &indices)?;
    geometry.groups.clear();
    Ok(geometry)
}
/// 7-vertex cap-and-shaft beam mesh shared by battle and deployment blades:
/// base spans `[-1, +1]` (total width `2 * half_width`), tip tapers to `[-0.8, +0.8]`,
/// shaft carries `u in [0.25, 1.0]` at full brightness, and the rounded tip dome
/// extends beyond `y = 1` over `u in [0.0, 0.25]`.
fn blade_mesh(cap_ratio: f32, base_extension: f32) -> Result<Geometry, String> {
    let t = TIP_TAPER as f32;
    let tip_y = 1.0_f32;
    let cap_y = tip_y + cap_ratio.max(0.0) * (1. + base_extension);
    mesh(
        &[
            -t, cap_y, 0., 0., 0., 1., 0.00, 0.,
             t, cap_y, 0., 0., 0., 1., 0.00, 1.,
            -t, tip_y, 0., 0., 0., 1., 0.25, 0.,
             t, tip_y, 0., 0., 0., 1., 0.25, 1.,
            0., tip_y, 0., 0., 0., 1., 0.25, 0.5,
            -1., -base_extension, 0., 0., 0., 1., 1.00, 0.,
             1., -base_extension, 0., 0., 0., 1., 1.00, 1.,
        ],
        &[2, 3, 0, 3, 1, 0, 5, 4, 2, 5, 6, 4, 6, 3, 4],
    )
}
/// White glow texture used when prepared content does not include the game's
/// `lightsabreglow`. Its shape follows that texture: a flat band at 221 across
/// the middle tenth, falling almost linearly to nothing at both long edges, a
/// short ramp at the tip end (u = 0) and a shorter one at the base end.
pub(super) fn glow_texture_pixels() -> [u8; GLOW_TEX_SIZE * GLOW_TEX_SIZE * 4] {
    // Alpha across the strip (out of 221) at |2v - 1| = 0, 1/8, ... 1.
    const ACROSS: [f64; 9] = [221., 210., 175., 128., 88., 56., 34., 15., 0.];
    let mut pixels = [0u8; GLOW_TEX_SIZE * GLOW_TEX_SIZE * 4];
    for y in 0..GLOW_TEX_SIZE {
        let v = (y as f64 + 0.5) / GLOW_TEX_SIZE as f64;
        let at_edge = (2. * v - 1.).abs() * 8.;
        let i = (at_edge.floor() as usize).min(7);
        let f = at_edge - i as f64;
        let across = ACROSS[i] + (ACROSS[i + 1] - ACROSS[i]) * f;
        for x in 0..GLOW_TEX_SIZE {
            let u = (x as f64 + 0.5) / GLOW_TEX_SIZE as f64;
            let along = (u / 0.22).min(1.) * ((1. - u) / 0.1).min(1.);
            let a = (across * along).round().clamp(0., 255.) as u8;
            let at = (y * GLOW_TEX_SIZE + x) * 4;
            pixels[at..at + 4].copy_from_slice(&[255, 255, 255, a]);
        }
    }
    pixels
}
pub(super) fn shared_glow_texture(bridge: &mut Bridge, prepared: Option<u32>) -> Result<u32, String> {
    match prepared {
        Some(id) => Ok(id),
        None => {
            let pixels = glow_texture_pixels();
            texture(bridge, GLOW_TEX_SIZE as i32, GLOW_TEX_SIZE as i32, &pixels)
        }
    }
}
/// Deterministic per-tick plasma shimmer in `[0.0, 1.0)` matching the 2005
/// game's `(1.5 + rand) * LightSaberWidth` outer glow jitter.
pub(super) fn shimmer(seed: u32, tick: f64) -> f64 {
    let step = tick.max(0.).floor() as u32;
    let mut h = seed.wrapping_mul(0x9e37_79b1) ^ step.wrapping_mul(0x85eb_ca77);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    f64::from(h & 0xffff) / 65536.
}
fn texture(bridge: &mut Bridge, width: i32, height: i32, pixels: &[u8]) -> Result<u32, String> {
    unsafe {
        let gl = &bridge.r.core.gl;
        let native = bridge.r.core.hold_texture(gl.create_texture()?);
        gl.bind_texture(glow::TEXTURE_2D, Some(native));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            width,
            height,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(pixels)),
        );
        for p in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, p, glow::LINEAR as i32);
        }
        for p in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, p, glow::CLAMP_TO_EDGE as i32);
        }
        let id = bridge.r.core.add_texture(native);
        bridge.actors.generated_image(id, width as u32, height as u32, pixels);
        Ok(id)
    }
}
pub(super) fn blade_blend(texture: Option<usize>, own: bool) -> Blend {
    // Respect the authored edge coverage even over bright scenery. Keep
    // the existing treatment of modded blades and flat colour fallbacks.
    if texture.is_some() && !own { Blend::Alpha } else { Blend::Additive }
}
impl Edge {
    pub fn new(
        data: assets::Edge,
        bridge: &mut Bridge,
        textures: &[u32],
        glow_texture: u32,
        pool: &mut Pool,
    ) -> Result<Self, String> {
        let diffuse = match data.texture {
            Some(i) => textures[i],
            None => texture(bridge, 1, 1, &data.color)?,
        };
        let material = |blend| Material {
            extended: None,
            kind: MaterialKind::Unlit,
            blend,
            cutout: false,
            double_sided: true,
            flags: 0,
            far: false,
            texture: Some(0),
            bump: None,
            detail: None,
            record: serde_json::json!({}),
        };
        let mut strip = |image, blend, mesh: Geometry, emissive| -> Result<_, String> {
            let material = material(blend);
            let surface = (&material).into();
            let (mut row, key) = material_row(bridge, &[image], material, false)?;
            let id = mesh.register(&mut bridge.r, &key)?;
            bridge.actors.admit(id, &mesh, surface);
            row[draw::REC_FLAGS] = (2 | draw::NO_SHADOW) as f64;
            row[draw::REC_LOOK + 3] = emissive;
            row[draw::REC_GEOMETRY] = f64::from(id);
            Ok((row, key, surface))
        };
        let (blade, _, _) = strip(diffuse, blade_blend(data.texture, data.own), data.emitter.core_mesh()?, BLADE_EMISSIVE)?;
        let (glow, key, surface) = strip(glow_texture, Blend::Additive, data.emitter.glow_mesh()?, GLOW_EMISSIVE)?;

        // Enhanced: the same strip in the blade's colour (its trail colour, else
        // the plain colour of a blade without a texture).
        let tint = match (data.trail, data.texture) {
            (Some([r, g, b, _]), _) => [r, g, b],
            (None, None) => [data.color[0], data.color[1], data.color[2]],
            (None, Some(_)) => [255, 255, 255],
        };
        let mut glow_tinted = glow;
        let mut tinted = glow_texture_pixels();
        for px in tinted.as_chunks_mut::<4>().0 {
            px[..3].copy_from_slice(&tint);
        }
        glow_tinted[draw::REC_TEXTURES] =
            f64::from(texture(bridge, GLOW_TEX_SIZE as i32, GLOW_TEX_SIZE as i32, &tinted)?);
        glow_tinted[draw::REC_LOOK + 3] = ENHANCED_GLOW_EMISSIVE;

        let mut trail_row = glow;
        trail_row[draw::REC_LOOK + 3] = 1.0;

        let trail = if let Some(color) = data.trail {
            pool.reserve(bridge, &key, surface)?;
            let mut pixels = [0; WIDTH * HEIGHT * 4];
            for (i, rgba) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let radius = (i % WIDTH) as f64 / (WIDTH - 1) as f64;
                let age = (i / WIDTH) as f64 / (HEIGHT - 1) as f64;
                let edge = (radius * 10.).min(1.) * ((1. - radius) * 14.).min(1.);
                rgba.copy_from_slice(&color);
                rgba[3] = (f64::from(color[3])
                    * (1. - age).powi(2)
                    * edge
                    * (0.20 + 0.80 * radius.sqrt()))
                .round() as u8;
            }
            Some(texture(bridge, WIDTH as i32, HEIGHT as i32, &pixels)?)
        } else {
            None
        };
        Ok(Self {
            emitter: data.emitter,
            turn_on_time: data.turn_on_time,
            blade,
            glow,
            glow_tinted,
            trail_row,
            trail,
            own: data.own,
        })
    }
    pub fn socket(&self) -> &Matrix4 {
        &self.emitter.socket
    }
    /// The edge a class's data gives, with nothing registered for drawing.
    #[cfg(test)]
    pub fn unregistered(data: &assets::Edge) -> Self {
        let row = [0.; draw::REC_STRIDE];
        Self {
            emitter: data.emitter,
            turn_on_time: data.turn_on_time,
            blade: row,
            glow: row,
            glow_tinted: row,
            trail_row: row,
            trail: data.trail.map(|_| 1),
            own: data.own,
        }
    }

    fn glow_row(&self, enhanced: bool) -> &Row {
        if enhanced && !self.own {
            &self.glow_tinted
        } else {
            &self.glow
        }
    }
}

// The core, halo and ribbon read the same final opacity as the held parts.
fn with_fade(mut row: Row, fade: f64) -> Row {
    row[draw::REC_FADE] = fade;
    row
}
impl Emitter {
    // Bake the hilt overlap into the mesh. Both strips then have the same
    // shaft transform and sort centre, even as the blade turns past the eye.
    pub fn core_mesh(&self) -> Result<Geometry, String> {
        let shaft = (self.length * (1. + BASE_EXTENSION)).max(1e-3);
        let cap = ((TIP_TAPER * self.width) / shaft).clamp(0.02, 0.25);
        blade_mesh(cap as f32, BASE_EXTENSION as f32)
    }

    /// Rounded tip cap extension relative to the outer glow halo's shaft length.
    pub fn glow_mesh(&self) -> Result<Geometry, String> {
        let shaft = self.length.max(1e-3);
        let mid_half_width = (GLOW_WIDTH_BASE + 0.5) * self.width;
        let cap = ((TIP_TAPER * mid_half_width) / shaft).clamp(0.04, 0.35);
        blade_mesh(cap as f32, 0.)
    }

    pub fn ends(&self, hand: &Matrix4, length: f64) -> [Vector3; 2] {
        let mut m = *hand;
        m.multiply(&self.socket);
        let e = m.elements;
        let base = Vector3::new(e[12], e[13], e[14]);
        let mut dir = Vector3::new(e[8], e[9], e[10]);
        dir.normalize()
            .multiply_scalar(self.length * length)
            .add(&base);
        [base, dir]
    }

    fn strip_sized(
        [base, tip]: [Vector3; 2],
        eye: &[f64; 3],
        half_width: f64,
    ) -> Option<Matrix4> {
        let mut axis = tip;
        axis.sub(&base);
        let axis_len_sq = axis.length_sq();
        if axis_len_sq < 1e-12 || half_width <= 0. {
            return None;
        }
        let mut sight = Vector3::new(eye[0], eye[1], eye[2]);
        sight.sub(&base);
        let mut side = Vector3::default();
        side.cross_vectors(&axis, &sight);
        if side.length_sq() < 1e-10 * axis_len_sq {
            let mut dir = axis;
            dir.normalize();
            let fallback = if dir.y.abs() < 0.9 {
                Vector3::new(0., 1., 0.)
            } else {
                Vector3::new(1., 0., 0.)
            };
            side.cross_vectors(&dir, &fallback);
            if side.length_sq() < 1e-12 {
                return None;
            }
        }
        side.normalize().multiply_scalar(half_width);
        let mut normal = Vector3::default();
        normal.cross_vectors(&side, &axis).normalize();
        let mut matrix = Matrix4::default();
        matrix
            .make_basis(&side, &axis, &normal)
            .set_position_v3(&base);
        Some(matrix)
    }

    /// Places the colored blade strip between `base - 0.04 * length` and `tip`,
    /// facing the eye with base half-width `self.width` (total base width `2 * width`).
    pub fn blade_strip(&self, ends: [Vector3; 2], eye: &[f64; 3]) -> Option<Matrix4> {
        Self::strip_sized(ends, eye, self.width)
    }

    /// Places the outer `lightsabreglow` halo strip between `base` and `tip`
    /// with shimmering half-width `(1.5 + shimmer) * self.width`.
    pub fn glow_strip(
        &self,
        ends: [Vector3; 2],
        eye: &[f64; 3],
        shimmer_unit: f64,
    ) -> Option<Matrix4> {
        let half_width = (GLOW_WIDTH_BASE + shimmer_unit.clamp(0., 1.)) * self.width;
        Self::strip_sized(ends, eye, half_width)
    }
}
#[derive(Clone, Copy, Default)]
struct Point {
    ends: [Vector3; 2],
    active: bool,
    tick: u32,
    global_on: bool,
    global: f64,
    state_on: bool,
    state: f64,
}
impl Point {
    fn ramp(value: f64, on: bool, seconds: f64, duration: f64) -> f64 {
        if duration <= 0. {
            return f64::from(u8::from(on));
        }
        if on {
            (value + seconds / duration).min(1.)
        } else {
            (value - seconds / duration).max(0.)
        }
    }
    fn global_at(self, tick: f64, turn_on_time: f64) -> f64 {
        let seconds = (tick - f64::from(self.tick)).max(0.) / 60.;
        Self::ramp(self.global, self.global_on, seconds, turn_on_time)
    }
    fn state_at(self, tick: f64) -> f64 {
        let seconds = (tick - f64::from(self.tick)).max(0.) / 60.;
        Self::ramp(self.state, self.state_on, seconds, STATE_RAMP)
    }
    fn length_at(self, tick: f64, turn_on_time: f64) -> f64 {
        self.global_at(tick, turn_on_time) * self.state_at(tick)
    }
}
#[derive(Clone, Copy)]
pub(super) struct History {
    points: [Point; HISTORY],
    next: usize,
    count: usize,
    last_attack: Option<u32>,
}
impl Default for History {
    fn default() -> Self {
        Self {
            points: [Point::default(); HISTORY],
            next: 0,
            count: 0,
            last_attack: None,
        }
    }
}
fn hermite(p0: Vector3, p1: Vector3, m0: Vector3, m1: Vector3, t: f64) -> Vector3 {
    let t2 = t * t;
    let t3 = t2 * t;
    let h00 = 2. * t3 - 3. * t2 + 1.;
    let h10 = t3 - 2. * t2 + t;
    let h01 = -2. * t3 + 3. * t2;
    let h11 = t3 - t2;
    Vector3::new(
        h00 * p0.x + h10 * m0.x + h01 * p1.x + h11 * m1.x,
        h00 * p0.y + h10 * m0.y + h01 * p1.y + h11 * m1.y,
        h00 * p0.z + h10 * m0.z + h01 * p1.z + h11 * m1.z,
    )
}
fn tangent(prev: Vector3, cur: Vector3, next: Vector3) -> Vector3 {
    let mut t = Vector3::new(
        0.5 * (next.x - prev.x),
        0.5 * (next.y - prev.y),
        0.5 * (next.z - prev.z),
    );
    let mut d0 = cur;
    d0.sub(&prev);
    let mut d1 = next;
    d1.sub(&cur);
    let cap = 1.2 * d0.length().min(d1.length());
    let len = t.length();
    if cap > 0. && len > cap {
        t.multiply_scalar(cap / len);
    }
    t
}
impl History {
    fn newest_first(&self) -> impl Iterator<Item = &Point> {
        (0..self.count).map(|n| &self.points[(self.next + HISTORY - n - 1) % HISTORY])
    }
    pub fn budget(&self, edge: &Edge, tick: f64, lifetime: f64) -> (usize, usize) {
        let mut past = self.newest_first().skip_while(|p| f64::from(p.tick) > tick);
        let Some(current) = past.next().or_else(|| self.newest_first().last()) else {
            return (0, 0);
        };
        let blade = if current.length_at(tick, edge.turn_on_time) > 0. { 2 } else { 0 };
        let mut newer = current;
        if edge.trail.is_some() && self.recent_attack(tick, lifetime) {
            if current.active && f64::from(current.tick) < tick {
                return (blade, 1);
            }
            for p in past {
                if tick - f64::from(newer.tick) >= lifetime {
                    break;
                }
                if p.active && newer.active {
                    return (blade, 1);
                }
                newer = p;
            }
        }
        (blade, 0)
    }
    fn recent_attack(&self, tick: f64, lifetime: f64) -> bool {
        self.last_attack
            .is_some_and(|t| tick - f64::from(t) <= lifetime)
    }
    pub fn publish(
        &mut self,
        tick: u32,
        hand: &Matrix4,
        edge: &Edge,
        global_on: bool,
        state_on: bool,
        attack: bool,
    ) {
        let last = self.newest_first().next().copied();
        if last.is_some_and(|p| p.tick >= tick) {
            return;
        }
        let lit = global_on && state_on;
        if attack && lit {
            self.last_attack = Some(tick);
        }
        let global = last.map_or(f64::from(u8::from(global_on)), |p| {
            p.global_at(tick.into(), edge.turn_on_time)
        });
        let state = last.map_or(f64::from(u8::from(state_on)), |p| p.state_at(tick.into()));
        let length = global * state;
        self.points[self.next] = Point {
            ends: edge.emitter.ends(hand, length),
            active: attack && lit,
            tick,
            global_on,
            global,
            state_on,
            state,
        };
        self.next = (self.next + 1) % HISTORY;
        self.count = (self.count + 1).min(HISTORY);
    }
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        edge: &Edge,
        hand: &Matrix4,
        fade: f64,
        tick: f64,
        eye: &[f64; 3],
        bridge: &mut Bridge,
        count: &mut usize,
        id: (u32, u32),
        part: usize,
        pool: &mut Pool,
    ) -> bool {
        let mut past = self.newest_first().skip_while(|p| f64::from(p.tick) > tick);
        let Some(current) = past
            .next()
            .copied()
            .or_else(|| self.newest_first().last().copied())
        else {
            return false;
        };
        let length = current.length_at(tick, edge.turn_on_time);
        let [base, tip] = edge.emitter.ends(hand, length);
        // A strip the full bank leaves out is counted there, as emit does.
        let strip = edge.emitter.blade_strip([base, tip], eye);
        if strip.is_some() && *count >= draw::MAX_RECORDS {
            bridge.r.instances.overflow.note_record_drop(1);
        }
        let blade = if let Some(matrix) = strip.filter(|_| *count < draw::MAX_RECORDS) {
            emit(bridge, count, &with_fade(edge.blade, fade), &matrix, None, id, part);
            let s = shimmer(id.0.wrapping_mul(31) ^ part as u32, tick);
            let glow_strip = edge.emitter.glow_strip([base, tip], eye, s);
            if glow_strip.is_some() && *count >= draw::MAX_RECORDS {
                bridge.r.instances.overflow.note_record_drop(1);
            }
            if let Some(glow_matrix) = glow_strip.filter(|_| *count < draw::MAX_RECORDS) {
                let glow = with_fade(*edge.glow_row(pool.enhanced), fade);
                emit(bridge, count, &glow, &glow_matrix, None, id, part + 1);
            }
            true
        } else {
            false
        };
        if pool.jobs.len() < MAX_RIBBONS {
            pool.jobs.extend(self.trail(edge, hand, fade, tick, (id, part), pool.trail_lifetime_for(edge)));
        }
        blade
    }
    /// How far the trail drawn at `tick` reaches, in metres from the blade: none without one.
    #[cfg(test)]
    pub fn trail_reach(&self, edge: &Edge, hand: &Matrix4, tick: f64, lifetime: f64) -> Option<f64> {
        Some(self.trail(edge, hand, 0., tick, ((0, 0), 0), lifetime)?.radius.sqrt())
    }
    /// The swing or flight trail behind the blade as it is at `tick`, held or flying at `hand`.
    fn trail(&self, edge: &Edge, hand: &Matrix4, fade: f64, tick: f64, (id, part): ((u32, u32), usize), lifetime: f64) -> Option<Job> {
        let texture = edge.trail.filter(|_| self.recent_attack(tick, lifetime))?;
        let mut past = self.newest_first().skip_while(|p| f64::from(p.tick) > tick);
        let current = past.next().or_else(|| self.newest_first().last())?;
        let [base, tip] = edge.emitter.ends(hand, current.length_at(tick, edge.turn_on_time));
        let mut ribbon = Job::new(with_fade(edge.trail_row, fade), texture, base, id, part + 2, lifetime);
        let mut samples = [([Vector3::default(); 2], 0.0_f64); MAX_SAMPLES];
        let mut n = 0usize;
        if current.active {
            samples[0] = ([base, tip], 0.);
            n = 1;
        }
        let mut last = [base, tip];
        let mut last_age = 0.;
        let mut active = current.active;
        for p in std::iter::once(current).chain(past) {
            let age = (tick - f64::from(p.tick)).max(0.);
            if age > last_age && active && p.active {
                let mut older = p.ends;
                if age > lifetime {
                    for (dst, from) in older.iter_mut().zip(last) {
                        let mut end = from;
                        end.lerp(dst, (lifetime - last_age) / (age - last_age));
                        *dst = end;
                    }
                }
                if n == 0 {
                    samples[0] = (last, last_age);
                    n = 1;
                }
                if n < MAX_SAMPLES {
                    samples[n] = (older, age.min(lifetime));
                    n += 1;
                }
            } else if n >= 2 {
                ribbon.emit_hermite(&samples[..n]);
                n = 0;
            } else if age > last_age && (!active || !p.active) {
                n = 0;
            }
            if age >= lifetime {
                break;
            }
            last = p.ends;
            last_age = age;
            active = p.active;
        }
        if n >= 2 {
            ribbon.emit_hermite(&samples[..n]);
        }
        (ribbon.segments > 0).then_some(ribbon)
    }
}
struct Job {
    row: Row,
    origin: Vector3,
    id: (u32, u32),
    part: usize,
    lifetime: f64,
    vertices: [[f32; 8]; 4 * SEGMENTS],
    segments: usize,
    radius: f64,
}
impl Job {
    fn new(
        mut row: Row,
        texture: u32,
        origin: Vector3,
        id: (u32, u32),
        part: usize,
        lifetime: f64,
    ) -> Self {
        row[draw::REC_TEXTURES] = texture.into();
        Self {
            row,
            origin,
            id,
            part,
            lifetime,
            vertices: [[0.; 8]; 4 * SEGMENTS],
            segments: 0,
            radius: 0.,
        }
    }
    fn emit_hermite(&mut self, samples: &[([Vector3; 2], f64)]) {
        let n = samples.len();
        if n < 2 {
            return;
        }
        for k in 0..n - 1 {
            let (p0, a0) = samples[k];
            let (p1, a1) = samples[k + 1];
            let prev = if k > 0 { samples[k - 1].0 } else { p0 };
            let next = if k + 2 < n { samples[k + 2].0 } else { p1 };
            let m0 = [
                if k > 0 {
                    tangent(prev[0], p0[0], p1[0])
                } else {
                    Vector3::new(p1[0].x - p0[0].x, p1[0].y - p0[0].y, p1[0].z - p0[0].z)
                },
                if k > 0 {
                    tangent(prev[1], p0[1], p1[1])
                } else {
                    Vector3::new(p1[1].x - p0[1].x, p1[1].y - p0[1].y, p1[1].z - p0[1].z)
                },
            ];
            let m1 = [
                if k + 2 < n {
                    tangent(p0[0], p1[0], next[0])
                } else {
                    Vector3::new(p1[0].x - p0[0].x, p1[0].y - p0[0].y, p1[0].z - p0[0].z)
                },
                if k + 2 < n {
                    tangent(p0[1], p1[1], next[1])
                } else {
                    Vector3::new(p1[1].x - p0[1].x, p1[1].y - p0[1].y, p1[1].z - p0[1].z)
                },
            ];
            let mut cur_ends = p0;
            let mut cur_age = a0;
            for step in 1..=SUBDIV {
                if self.segments >= SEGMENTS {
                    return;
                }
                let t = step as f64 / SUBDIV as f64;
                let next_ends = [
                    hermite(p0[0], p1[0], m0[0], m1[0], t),
                    hermite(p0[1], p1[1], m0[1], m1[1], t),
                ];
                let next_age = a0 + (a1 - a0) * t;
                self.segment(cur_ends, next_ends, cur_age, next_age);
                cur_ends = next_ends;
                cur_age = next_age;
            }
        }
    }
    fn segment(&mut self, newer: [Vector3; 2], older: [Vector3; 2], young: f64, old: f64) {
        if self.segments >= SEGMENTS {
            return;
        }
        let first = self.segments * 4;
        for (i, (point, age)) in [
            (newer[0], young),
            (newer[1], young),
            (older[0], old),
            (older[1], old),
        ]
        .into_iter()
        .enumerate()
        {
            let mut local = point;
            local.sub(&self.origin);
            self.radius = self.radius.max(local.length_sq());
            let u = (0.5 + (i % 2) as f64 * (WIDTH - 1) as f64) / WIDTH as f64;
            let v = (0.5 + age / self.lifetime * (HEIGHT - 1) as f64) / HEIGHT as f64;
            self.vertices[first + i] = [
                local.x as f32,
                local.y as f32,
                local.z as f32,
                0.,
                0.,
                1.,
                u as f32,
                v as f32,
            ];
        }
        self.segments += 1;
    }
}
#[derive(Default)]
pub(super) struct Pool {
    geometries: Vec<u32>,
    indices: Vec<u32>,
    jobs: Vec<Job>,
    /// The saberEffects setting is Enhanced.
    pub(super) enhanced: bool,
}
impl Pool {
    /// How long a swing trail of `edge` lasts: Classic's for a blade an enabled mod changed.
    pub(super) fn trail_lifetime_for(&self, edge: &Edge) -> f64 {
        if edge.own { CLASSIC_TRAIL_LIFETIME } else { self.trail_lifetime() }
    }
    /// How long a swing trail lasts, in 60 Hz ticks.
    pub(super) fn trail_lifetime(&self) -> f64 {
        if self.enhanced { ENHANCED_TRAIL_LIFETIME } else { CLASSIC_TRAIL_LIFETIME }
    }
    fn reserve(&mut self, bridge: &mut Bridge, key: &str, surface: crate::graphics::actors::Surface) -> Result<(), String> {
        if !self.geometries.is_empty() {
            return Ok(());
        }
        let geometry = trail_geometry()?;
        for _ in 0..MAX_RIBBONS {
            let id = geometry.register(&mut bridge.r, key)?;
            bridge.actors.admit_stream(id, &geometry, surface);
            self.geometries.push(id);
        }
        if bridge.actors.enabled() {
            self.indices = geometry.indices;
        }
        self.jobs.reserve_exact(MAX_RIBBONS);
        Ok(())
    }
    pub fn emit(&mut self, bridge: &mut Bridge, records: &mut usize) -> (usize, usize) {
        let rows =
            &bridge.r.core.input[draw::IN_RECORDS..draw::IN_RECORDS + *records * draw::REC_STRIDE];
        let blended = rows
            .as_chunks::<{ draw::REC_STRIDE }>()
            .0
            .iter()
            .filter(|r| {
                matches!(
                    r[draw::REC_KIND],
                    draw::KIND_BLENDED | draw::KIND_BLENDED_RIGID
                )
            })
            .count();
        let blended_room = draw::MAX_BLENDED.saturating_sub(blended);
        let room = blended_room.min(draw::MAX_RECORDS - *records);
        if self.jobs.len() > room {
            // Charge the refusal to the bank that refused it, as the
            // renderer's packing does, so the next diagnosis is not misled.
            if blended_room <= draw::MAX_RECORDS - *records {
                bridge.r.instances.overflow.note_blended_drop(self.jobs.len() - room);
            } else {
                bridge.r.instances.overflow.note_record_drop(self.jobs.len() - room);
            }
        }
        let mut triangles = 0;
        let ribbons = self.jobs.len().min(room);
        for (job, &geometry) in self.jobs.iter_mut().take(room).zip(&self.geometries) {
            let vertex = &job.vertices[..job.segments * 4];
            bridge.r.core.geometry_buffer_sub_data(
                geometry,
                0,
                0,
                crate::session::bytes(vertex.as_flattened()),
            );
            bridge.r.core.geometry_count(geometry, job.segments * 6);
            if bridge.actors.enabled() {
                bridge.actors.stream_indices(geometry, &self.indices[..job.segments * 6]);
                bridge.actors.stream_vertices(geometry, vertex, [255; 4]);
            }
            job.row[draw::REC_GEOMETRY] = geometry.into();
            job.row[draw::REC_SPHERE..draw::REC_SPHERE + 3].fill(0.);
            job.row[draw::REC_SPHERE + 3] = job.radius.sqrt();
            let mut world = Matrix4::default();
            world.set_position_v3(&job.origin);
            emit(bridge, records, &job.row, &world, None, job.id, job.part);
            triangles += 2 * job.segments;
        }
        self.jobs.clear();
        (ribbons, triangles)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_unmodified_textured_blades_composite_their_colour_over_the_scene() {
        assert_eq!(blade_blend(Some(2), false), Blend::Alpha);
        assert_eq!(blade_blend(Some(2), true), Blend::Additive);
        assert_eq!(blade_blend(None, false), Blend::Additive);
        assert_eq!(blade_blend(None, true), Blend::Additive);
    }

    #[test]
    fn adjacent_segments_sample_the_same_fade_at_the_join() {
        let point = [Vector3::default(), Vector3::new(0., 1., 0.)];
        let mut job = Job::new(
            [0.; draw::REC_STRIDE],
            0,
            point[0],
            (0, 0),
            0,
            CLASSIC_TRAIL_LIFETIME,
        );
        for i in [0., 0.125, 0.5, 0.875, 1.] {
            job.segments = 0;
            job.segment(point, point, i, 2. + i);
            job.segment(point, point, 2. + i, 5. + i);
            assert_eq!(job.vertices[2][7], job.vertices[4][7]);
            assert_eq!(job.vertices[3][7], job.vertices[5][7]);
            assert!(job.vertices[6][7] > job.vertices[4][7]);
        }
    }

    #[test]
    fn trail_pool_geometry_leaves_groups_empty_for_dynamic_index_counts() {
        let geometry = trail_geometry().unwrap();
        assert_eq!(geometry.vertices, 4 * SEGMENTS);
        assert_eq!(geometry.indices.len(), 6 * SEGMENTS);
        assert!(geometry.groups.is_empty(), "a static capacity group overrides geometry_count on reuse");
    }

    #[test]
    fn blade_mesh_has_tapered_shaft_and_rounded_tip_cap_uvs() {
        let g = blade_mesh(0.064, 0.).unwrap();
        assert_eq!(g.vertices, 7);
        assert_eq!(g.indices.len(), BLADE_INDICES);
        let raw = &g.buffers[0];
        let v = |i: usize| -> [f32; 8] {
            std::array::from_fn(|k| {
                let at = (i * 8 + k) * 4;
                f32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]])
            })
        };
        // Tip cap extends 0.064 past y=1 at u=0.0, width [-0.8, +0.8].
        assert!((v(0)[0] + 0.8).abs() < 1e-6 && (v(0)[1] - 1.064).abs() < 1e-6 && v(0)[6] == 0.0);
        assert!((v(1)[0] - 0.8).abs() < 1e-6 && (v(1)[1] - 1.064).abs() < 1e-6 && v(1)[7] == 1.0);
        // Tip seam at y=1, u=0.25 with center seam vertex at (0, 1) UV (0.25, 0.5).
        assert!((v(2)[6] - 0.25).abs() < 1e-6 && (v(4)[0]).abs() < 1e-6 && (v(4)[7] - 0.5).abs() < 1e-6);
        // Base spans full [-1, +1] half-width at y=0, u=1.0.
        assert!((v(5)[0] + 1.0).abs() < 1e-6 && (v(6)[0] - 1.0).abs() < 1e-6 && (v(5)[6] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn blade_and_glow_strips_apply_half_width_base_extension_and_end_on_guard() {
        let mut socket = Matrix4::default();
        socket.make_rotation_y(std::f64::consts::FRAC_PI_2);
        socket.set_position_v3(&Vector3::new(0., 3., 0.));
        let emitter = Emitter { socket, width: 0.25, length: 2.5 };
        let mut hand = Matrix4::default();
        hand.set_position_v3(&Vector3::new(1., 0., 4.));
        let ends = emitter.ends(&hand, 1.);

        let core = emitter.blade_strip(ends, &[1., 3., 9.]).unwrap();
        let mesh = emitter.core_mesh().unwrap();
        let y = |i: usize| {
            let at = (8 * i + 1) * 4;
            f32::from_le_bytes(mesh.buffers[0][at..at + 4].try_into().unwrap()) as f64
        };
        // Base still reaches 0.10 into the hilt, and the tip extends 0.20.
        assert!((core.elements[12] + y(5) * core.elements[4] - 0.9).abs() < 1e-6);
        assert!((core.elements[12] + y(0) * core.elements[4] - 3.7).abs() < 1e-6);
        // Half-width column length equals emitter.width (mesh spans [-1, +1] -> total width 2 * width).
        assert!((core.elements[1] + 0.25).abs() < 1e-9);

        let glow = emitter.glow_strip(ends, &[1., 3., 9.], 0.5).unwrap();
        // Outer glow has no base shift and half-width (1.5 + 0.5) * 0.25 = 0.50.
        assert!((glow.elements[12] - 1.0).abs() < 1e-9);
        assert!((glow.elements[4] - 2.5).abs() < 1e-9);
        assert!((glow.elements[1] + 0.50).abs() < 1e-9);
        for x in [0., 5.] {
            let eye = [x, 3., 9.];
            let core = emitter.blade_strip(ends, &eye).unwrap();
            let halo = emitter.glow_strip(ends, &eye, 0.5).unwrap();
            // Both renderers transform the same on-axis bounding sphere
            // centre. The core and halo must tie exactly for either facing.
            assert_eq!(core.elements[4..7], halo.elements[4..7]);
            assert_eq!(core.elements[12..15], halo.elements[12..15]);
        }

        // End-on camera along the blade axis still produces a valid strip instead of vanishing.
        let end_on = emitter.blade_strip(ends, &[10., 3., 4.]).unwrap();
        let side_len = (end_on.elements[0].powi(2) + end_on.elements[1].powi(2) + end_on.elements[2].powi(2)).sqrt();
        assert!((side_len - 0.25).abs() < 1e-9);

        // Retracted blade produces no strip.
        assert!(emitter.blade_strip(emitter.ends(&hand, 0.), &[1., 8., 4.]).is_none());
    }

    #[test]
    fn hermite_ribbon_subdivides_arc_smoothly_over_classic_lifetime() {
        let mut job = Job::new(
            [0.; draw::REC_STRIDE],
            0,
            Vector3::default(),
            (0, 0),
            0,
            CLASSIC_TRAIL_LIFETIME,
        );
        let samples = [
            ([Vector3::new(0., 0., 0.), Vector3::new(1., 0., 0.)], 0.),
            ([Vector3::new(0., 0., 0.), Vector3::new(0.7, 0.7, 0.)], 2.),
            ([Vector3::new(0., 0., 0.), Vector3::new(0., 1., 0.)], 4.),
        ];
        job.emit_hermite(&samples);
        assert_eq!(job.segments, 2 * SUBDIV);
        // Consecutive subdivided quads share exact vertex positions and fade UVs.
        for s in 0..job.segments - 1 {
            assert_eq!(job.vertices[s * 4 + 2], job.vertices[(s + 1) * 4]);
            assert_eq!(job.vertices[s * 4 + 3], job.vertices[(s + 1) * 4 + 1]);
        }
    }

    #[test]
    fn analytic_glow_texture_is_white_and_fades_cleanly_at_borders() {
        let pixels = glow_texture_pixels();
        let alpha = |x: usize, y: usize| pixels[(y * GLOW_TEX_SIZE + x) * 4 + 3];
        // Center shaft is bright; tip extreme, outer edges, and base extreme fade low.
        assert!(alpha(20, 16) > 190);
        assert!(alpha(0, 16) < alpha(10, 16));
        assert!(alpha(20, 0) < 20 && alpha(20, 31) < 20);
        assert!(alpha(31, 16) < alpha(20, 16));
        for px in pixels.chunks_exact(4) {
            assert_eq!(&px[..3], &[255, 255, 255]);
        }
    }

    fn test_edge(turn_on_time: f64) -> Edge {
        Edge {
            emitter: Emitter { socket: Matrix4::default(), width: DEFAULT_WIDTH, length: 1.0 },
            turn_on_time,
            blade: [0.; draw::REC_STRIDE],
            glow: [0.; draw::REC_STRIDE],
            glow_tinted: [0.; draw::REC_STRIDE],
            trail_row: [0.; draw::REC_STRIDE],
            trail: None,
            own: false,
        }
    }

    #[test]
    fn held_fade_preserves_brightness_and_does_not_leak_to_a_thrown_saber() {
        let mut edge = test_edge(DEFAULT_TURN_ON_TIME);
        edge.blade[draw::REC_LOOK + 3] = BLADE_EMISSIVE;
        edge.glow[draw::REC_LOOK + 3] = GLOW_EMISSIVE;
        edge.glow_tinted[draw::REC_LOOK + 3] = ENHANCED_GLOW_EMISSIVE;
        edge.trail_row[draw::REC_LOOK + 3] = 1.;
        for (enhanced, own, gain) in [
            (false, false, GLOW_EMISSIVE),
            (true, false, ENHANCED_GLOW_EMISSIVE),
            (true, true, GLOW_EMISSIVE),
        ] {
            edge.own = own;
            for fade in [0.5, 0.94, 0.] {
                let core = with_fade(edge.blade, fade);
                let glow = with_fade(*edge.glow_row(enhanced), fade);
                let ribbon = Job::new(
                    with_fade(edge.trail_row, fade),
                    7,
                    Vector3::default(),
                    (3, 4),
                    8,
                    CLASSIC_TRAIL_LIFETIME,
                );
                for (row, brightness) in [(&core, BLADE_EMISSIVE), (&glow, gain), (&ribbon.row, 1.)] {
                    assert_eq!(row[draw::REC_FADE], fade);
                    assert_eq!(row[draw::REC_LOOK + 3], brightness);
                }
                assert_eq!(ribbon.row[draw::REC_TEXTURES], 7.);
                assert_eq!(edge.blade[draw::REC_FADE], 0.);
                assert_eq!(edge.glow_row(enhanced)[draw::REC_FADE], 0.);
                assert_eq!(edge.trail_row[draw::REC_FADE], 0.);
            }
        }
    }

    #[test]
    fn global_and_per_blade_ramps_multiply_and_reverse_smoothly() {
        let edge = test_edge(DEFAULT_TURN_ON_TIME);
        let hand = Matrix4::default();
        let mut h = History::default();

        // Spawn lit: immediately extended without fade-in.
        h.publish(60, &hand, &edge, true, true, false);
        assert!((h.newest_first().next().unwrap().length_at(60., edge.turn_on_time) - 1.0).abs() < 1e-6);

        // Crouch turns global off over 0.20 s (12 ticks at 60 Hz): halfway at +6 ticks.
        h.publish(61, &hand, &edge, false, true, false);
        let half = h.newest_first().next().unwrap().length_at(67., edge.turn_on_time);
        assert!((half - 0.5).abs() < 1e-6, "half retract {half}");
        assert_eq!(h.newest_first().next().unwrap().length_at(73., edge.turn_on_time), 0.0);

        // Standing back up halfway through retraction reverses smoothly from 0.5 toward 1.0.
        h.publish(67, &hand, &edge, true, true, false);
        assert!((h.newest_first().next().unwrap().length_at(67., edge.turn_on_time) - 0.5).abs() < 1e-6);
        assert!((h.newest_first().next().unwrap().length_at(70., edge.turn_on_time) - 0.75).abs() < 1e-6);
        assert!((h.newest_first().next().unwrap().length_at(73., edge.turn_on_time) - 1.0).abs() < 1e-6);

        // Combo-state blade off ramps independently over 0.10 s (6 ticks at 60 Hz).
        let mut off_at_idle = History::default();
        off_at_idle.publish(10, &hand, &edge, true, false, false);
        assert_eq!(off_at_idle.newest_first().next().unwrap().length_at(10., edge.turn_on_time), 0.0);
        off_at_idle.publish(11, &hand, &edge, true, true, true);
        let mid = off_at_idle.newest_first().next().unwrap().length_at(14., edge.turn_on_time);
        assert!((mid - 0.5).abs() < 1e-6, "state half ignite {mid}");
        assert!((off_at_idle.newest_first().next().unwrap().length_at(17., edge.turn_on_time) - 1.0).abs() < 1e-6);

        // Global and state ramps multiply when both change together.
        off_at_idle.publish(20, &hand, &edge, false, false, false);
        let both_mid = off_at_idle.newest_first().next().unwrap().length_at(23., edge.turn_on_time);
        assert!((both_mid - 0.75 * 0.5).abs() < 1e-6, "combined {both_mid}");
    }

    #[test]
    fn a_blades_trail_is_counted_for_its_lifetime_in_classic_and_enhanced() {
        let mut edge = test_edge(DEFAULT_TURN_ON_TIME);
        edge.trail = Some(1);
        let mut h = History::default();
        for t in 10..=14u32 {
            let mut m = Matrix4::default();
            m.elements[12] = f64::from(t - 10) * 0.4;
            h.publish(t, &m, &edge, true, true, true);
        }
        // Active during motion in both Classic (7.2 ticks) and Enhanced (12.0 ticks).
        assert_eq!(h.budget(&edge, 14., CLASSIC_TRAIL_LIFETIME), (2, 1));
        assert_eq!(h.budget(&edge, 14., ENHANCED_TRAIL_LIFETIME), (2, 1));
        // After 8 ticks (past Classic 7.2, within Enhanced 12.0): Classic expires, Enhanced persists.
        let mut end = Matrix4::default();
        end.elements[12] = 1.6;
        h.publish(15, &end, &edge, true, true, false);
        assert_eq!(h.budget(&edge, 22., CLASSIC_TRAIL_LIFETIME), (2, 0));
        assert_eq!(h.budget(&edge, 22., ENHANCED_TRAIL_LIFETIME), (2, 1));
        assert_eq!(h.budget(&edge, 27., ENHANCED_TRAIL_LIFETIME), (2, 0));
    }
}
