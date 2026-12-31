//! The map's rain over the
//! shared Weather state of bfe-environment: falling drops placed by the
//! vertex shader from fixed seeds and the rain's clock, cut off under roofs
//! by a small cache of cover heights. rainEffects picks the look: Classic is
//! a single batch in 2004 and a repeated field of drops in 2005. Enhanced
//! covers a wider area, with a
//! ground mist, splashes where drops land and streak sheets in the middle
//! distance.
use super::replay::Collision;
use crate::render_bridge::Bridge;
use bfe_content_native::{BattleContent, GameFamily};
use bfe_environment::common::{Camera, Eye, Frustum, Stereo};
use bfe_environment::weather::{self as rain, Impact, Weather};
use bfe_render::{effect_layout as layout, effects as render};

#[cfg(test)]
pub(super) mod headset;

const IMPACTS: usize = 96 * 2;
const MIST: usize = 48;
const SHEETS_SIZE: usize = 256;

// The map's precipitation (world.weather): what both looks start from.
struct Data {
    range: f64,
    classic_count: Option<usize>,
    capacity: usize,
    wind: [f64; 2],
    velocity: f64,
    velocity_range: f64,
    width: f64,
    streak: f64,
    color: [f64; 3],
    alpha: [f64; 2],
}

pub struct Rain {
    pub enhanced: bool,
    /// An enabled mod changed the map's rain: the Enhanced rain steps aside for it.
    pub own: bool,
    data: Data,
    state: Weather,
    seeds: Vec<f32>,
    drops: u32,
    mist: u32,
    sheets: u32,
    impacts: u32,
    // The cover cache's texture: its source and sample, and the renderer's
    // id for it.
    cover: (u32, u32, u32),
    cover_size: usize,
    at: usize,
    collision: Collision,
    world: u32,
    water: Option<bfe_sim::units::water::WaterState>,
    /// Precipitation's GroundEffect (rainsplash), its rate a second and its
    /// spread around the camera, m.
    pub ground: Option<(String, f64, f64)>,
    ground_clock: f64,
    ground_state: u32,
    /// Where the ground effect goes off this frame (Classic rain).
    pub splashes: Vec<[f64; 3]>,
    /// Frames the rain was drawn.
    pub frames: u64,
}

fn number(v: &serde_json::Value, key: &str, fallback: f64) -> f64 {
    v[key][0].as_f64().or_else(|| v[key].as_f64()).unwrap_or(fallback)
}

fn uses_flake_field(family: GameFamily, precipitation: &serde_json::Value) -> bool {
    precipitation.is_object()
        && (family == GameFamily::Swbf2 || precipitation["Type"][0].as_str().is_some_and(|t| t.eq_ignore_ascii_case("quads")))
}

#[test]
fn only_battlefront_two_adds_rain_to_the_snow_field() {
    let rain = serde_json::json!({"Type": ["Streaks"]});
    let snow = serde_json::json!({"Type": ["Quads"]});
    assert!(!uses_flake_field(GameFamily::Swbf1, &rain));
    assert!(uses_flake_field(GameFamily::Swbf2, &rain));
    for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
        assert!(uses_flake_field(family, &snow));
        assert!(!uses_flake_field(family, &serde_json::Value::Null));
    }
}

impl Rain {
    /// Published batch identities in drawing order and the current collision
    /// heights. A second view can read these without advancing Weather.
    pub(crate) fn published(&self) -> ([u32; 4], &[f32]) {
        let cover = &self.state.cover;
        ([self.sheets, self.drops, self.mist, self.impacts], &cover.heights[..cover.cells()])
    }

    /// None on a map without rain (no precipitation, or snow's Quads).
    /// `at`: where its floats start in the effect data; it reserves them.
    pub fn new(content: &BattleContent, bridge: &mut Bridge, gpu: &mut crate::resources::Resources, collision: Collision, world: u32, at: usize) -> Result<Option<Self>, String> {
        let weather = &content.map["weather"];
        let p = &weather["precipitation"];
        if !p.is_object() || p["Type"][0].as_str().is_some_and(|t| t.eq_ignore_ascii_case("quads")) {
            return Ok(None);
        }
        let range = number(p, "Range", 12.5).clamp(4., 40.);
        let count = (number(p, "ParticleDensity", 256.).round() as usize).clamp(32, 2048);
        let color = p["Color"].as_array().map_or([216., 220., 228.], |c| std::array::from_fn(|i| c.get(i).and_then(|v| v.as_f64()).unwrap_or(0.)));
        let alpha = p["AlphaMinMax"].as_array().map_or([0.3, 0.45], |a| std::array::from_fn(|i| a.get(i).and_then(|v| v.as_f64()).unwrap_or(0.)));
        // Enhanced draws up to 32 times the map's drops (Weather.capacity).
        let capacity = (count * 32).min(8192);
        let data = Data {
            range,
            classic_count: (!uses_flake_field(content.family, p)).then_some(count),
            capacity,
            wind: [weather["wind"][0].as_f64().unwrap_or(0.), weather["wind"][1].as_f64().unwrap_or(0.)],
            velocity: number(p, "Velocity", 9.),
            velocity_range: number(p, "VelocityRange", 1.),
            width: number(p, "ParticleSize", 0.02),
            streak: number(p, "StreakLength", 1.),
            color: color.map(|c| c / 255.),
            alpha,
        };
        let mut seeds = vec![0.; capacity * 4];
        rain::seeds(&mut seeds);
        let shadows = bridge.shadow_cascades() > 0;
        // The cover cache: a square of float heights, nearest sampling.
        let cover_size = 32;
        let source = gpu.source(&cover_desc(cover_size))?;
        gpu.source_pixels(source, &vec![0u8; cover_size * cover_size * 4])?;
        let sample = gpu.sample(source, NEAREST)?;
        gpu.upload(sample)?;
        let cover_texture = bridge.r.core.add_texture(gpu.texture(sample)?);
        // The sheets' streak texture, made once.
        let mut streaks = vec![0u8; SHEETS_SIZE * SHEETS_SIZE * 4];
        rain::streaks(&mut streaks);
        let streak_source = gpu.source(
            &serde_json::json!({"width":SHEETS_SIZE,"height":SHEETS_SIZE,"depth":1,"target":glow::TEXTURE_2D,"format":1023,"dataType":1009,"srgb":false}).to_string(),
        )?;
        gpu.source_pixels(streak_source, &streaks)?;
        let streak_sample = gpu.sample(
            streak_source,
            r#"{"wrapS":1000,"wrapT":1000,"wrapR":1000,"min":1006,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#,
        )?;
        gpu.upload(streak_sample)?;
        let streak_texture = bridge.r.core.add_texture(gpu.texture(streak_sample)?);
        let cover = cover_texture as i32;
        let drops = bridge.effect_batch(layout::RAIN as u32, 0, shadows, -1, capacity as u32, -1, &[cover])?;
        let mist = bridge.effect_batch(layout::RAIN as u32, 0, shadows, -1, MIST as u32, -1, &[cover])?;
        let impacts = bridge.effect_batch(layout::IMPACTS as u32, 0, shadows, -1, IMPACTS as u32, -1, &[])?;
        let sheets = bridge.effect_batch(layout::RAIN_SHEETS as u32, 0, shadows, -1, 1, -1, &[streak_texture as i32, cover])?;
        let map = content.map["name"].as_str().unwrap_or("");
        let own = !map.is_empty() && content.mod_changes.map_entry(map, "weather", "precipitation");
        if own {
            super::mod_look("rain", map);
        }
        let rain = Self {
            // The mod's own rain from the start; the first frame sets the mode it draws in.
            enhanced: !own,
            own,
            state: Weather::new(true, (range * 3.2).min(40.), 32),
            data,
            seeds,
            drops,
            mist,
            sheets,
            impacts,
            cover: (source, sample, cover_texture),
            cover_size,
            at,
            collision,
            world,
            water: super::water::new(content),
            ground: p["GroundEffect"][0].as_str().filter(|n| !n.is_empty()).map(|name| {
                (name.to_string(), number(p, "GroundEffectsPerSec", 0.).max(0.), number(p, "GroundEffectSpread", 0.).max(0.))
            }),
            ground_clock: 0.,
            ground_state: 0x2f6b_1d35,
            splashes: Vec::new(),
            frames: 0,
        };
        bridge.fx_reserve((at + rain.floats()) as u32);
        Ok(Some(rain))
    }

    fn floats(&self) -> usize {
        // Drops and mist: seeds then 23 values; splashes: 8 floats each and
        // one value; sheets: 16 values.
        (self.data.capacity * 4 + 23) + (MIST * 4 + 23) + (IMPACTS * 8 + 1) + 16
    }

    /// The end of its floats in the effect data.
    pub fn end(&self) -> usize {
        self.at + self.floats()
    }

    // Weather.applyMode: Enhanced widens the rain and fills a finer cover
    // cache; either way the cache is filled whole on the next frame.
    fn range(&self) -> f64 {
        if self.enhanced {
            (self.data.range * 3.2).min(40.)
        } else {
            self.data.range
        }
    }

    fn splash(&mut self, dt: f64, eye: [f64; 3]) {
        let (collision, world, water) = (&self.collision, self.world, &self.water);
        let down = |x: f64, y: f64, z: f64| {
            let ray = bfe_sim::collision::Ray { ox: x, oy: y, oz: z, dx: 0., dy: -1., dz: 0. };
            collision.borrow_mut().ray_hit(world, ray, 512., -1).map(|(_, h)| h)
        };
        let over = |x: f64, z: f64| water.as_ref().filter(|w| w.over(x, z)).map(|w| w.level());
        // The map's rain ground effect, Classic only (Enhanced draws its own
        // splashes): GroundEffectsPerSec of them, each at a random point
        // within GroundEffectSpread of the camera, on ground open to the sky.
        if let Some((_, rate, spread)) = self.ground.as_ref().filter(|g| g.1 > 0. && g.2 > 0.) {
            self.ground_clock = (self.ground_clock + dt * rate).min(8.);
            let mut random = || {
                self.ground_state = self.ground_state.wrapping_mul(1664525).wrapping_add(1013904223);
                f64::from(self.ground_state) / 4294967296.
            };
            while self.ground_clock >= 1. {
                self.ground_clock -= 1.;
                let (r, a) = (spread * random().sqrt(), random() * std::f64::consts::TAU);
                let (x, z) = (eye[0] + r * a.cos(), eye[2] + r * a.sin());
                let Some(floor) = down(x, eye[1] + 30., z) else { continue };
                let up = bfe_sim::collision::Ray { ox: x, oy: floor.py + 0.1, oz: z, dx: 0., dy: 1., dz: 0. };
                if collision.borrow_mut().ray_hit(world, up, 200., -1).is_none() {
                    self.splashes.push([x, over(x, z).map_or(floor.py, |level| floor.py.max(level)), z]);
                }
            }
        }
    }

    /// Weather.update once the camera is posed, and its draws.
    /// `camera`: the frame's projection then view matrix (unused beyond
    /// the eye today), `eye` the camera's position.
    pub fn frame(&mut self, dt: f64, eye: [f64; 3], gpu: &mut crate::resources::Resources, bridge: &mut Bridge) {
        self.splashes.clear();
        let count = if self.enhanced {
            self.data.capacity
        } else {
            self.splash(dt, eye);
            // The 2005 field draws the drops and maintains its own cover.
            let Some(count) = self.data.classic_count else {
                self.cover_size = 0;
                return;
            };
            count
        };
        let size = if self.enhanced { 32 } else { 16 };
        if size != self.cover_size || self.state.cover.size != size {
            self.cover_size = size;
            self.state.set_mode(self.enhanced, self.range(), size);
        }
        let mut frame = [0.; bfe_environment::layout::weather_frame::STRIDE];
        frame[bfe_environment::layout::weather_frame::DT] = dt;
        frame[bfe_environment::layout::weather_frame::POSITION..][..3].copy_from_slice(&eye);
        let mut result = [0.; bfe_environment::layout::weather_result::STRIDE];
        let (collision, world, water) = (&self.collision, self.world, &self.water);
        let down = |x: f64, y: f64, z: f64| {
            let ray = bfe_sim::collision::Ray { ox: x, oy: y, oz: z, dx: 0., dy: -1., dz: 0. };
            collision.borrow_mut().ray_hit(world, ray, 512., -1).map(|(_, h)| h)
        };
        let over = |x: f64, z: f64| water.as_ref().filter(|w| w.over(x, z)).map(|w| w.level());
        let mut height = |x: f64, y: f64, z: f64| {
            let floor = down(x, y, z).map_or(-100000., |h| h.py);
            over(x, z).map_or(floor, |level| floor.max(level))
        };
        let mut cast = |x: f64, y: f64, z: f64| {
            let hit = down(x, y, z);
            let (mut y, normal) = hit.map_or((f64::NEG_INFINITY, [0., 1., 0.]), |h| (h.py, [h.nx, h.ny, h.nz]));
            let level = over(x, z);
            let water = level.is_some_and(|l| l >= y);
            if let Some(level) = level {
                y = y.max(level);
            }
            Impact { y, normal, water }
        };
        self.state.update(&frame, &mut height, &mut cast, &mut result);
        use bfe_environment::layout::weather_result as wr;
        if result[wr::CHANGED] != 0. {
            let cells = self.cover_size * self.cover_size;
            let bytes: Vec<u8> = self.state.cover.heights[..cells].iter().flat_map(|h| h.to_le_bytes()).collect();
            let resized = gpu.source_desc(self.cover.0, &cover_desc(self.cover_size)).is_ok();
            if resized && gpu.source_pixels(self.cover.0, &bytes).is_ok() && gpu.upload(self.cover.1).is_ok() {
                if let Ok(texture) = gpu.texture(self.cover.1) {
                    // A new size reallocates the cover under a new GL name,
                    // which the rain batches hold too.
                    let _ = bridge.r.replace_sample_texture(self.cover.2 as usize, texture);
                }
            }
        }
        if result[wr::COVERED] == 0. {
            return;
        }
        self.frames += 1;
        let (enhanced, range) = (self.enhanced, self.range());
        let cell = self.state.cover.cell;
        let d = &self.data;
        let values = |effect: f64| -> [f32; 23] {
            let mut v = [0f32; 23];
            let list = [
                eye[0], eye[1], eye[2],
                result[wr::CAMERA_MOTION], result[wr::CAMERA_MOTION + 1], result[wr::CAMERA_MOTION + 2],
                d.wind[0], d.wind[1], result[wr::RAIN_TIME], range, d.velocity, d.velocity_range, d.width, d.streak,
                enhanced as u8 as f64, effect, cell, self.cover_size as f64, d.color[0], d.color[1], d.color[2], d.alpha[0], d.alpha[1],
            ];
            for (slot, value) in v.iter_mut().zip(list) {
                *slot = value as f32;
            }
            v
        };
        let mut draws = bridge.r.effects.input[render::IN_DRAWS] as usize;
        let mut draw = |bridge: &mut Bridge, batch: u32, count: usize, at: usize, order: f64| {
            if draws == render::MAX_DRAWS {
                return;
            }
            let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
            row.fill(0.);
            row[..6].copy_from_slice(&[render::KIND_BATCH as f64, batch as f64, count as f64, 0., at as f64, count as f64]);
            row[render::DRAW_KEY + 1] = order;
            row[render::DRAW_KEY + 5] = batch as f64;
            draws += 1;
        };
        // The drops: their seeds, then the values.
        let drops_at = self.at;
        let data = &mut bridge.r.effects.data;
        data[drops_at..drops_at + count * 4].copy_from_slice(&self.seeds[..count * 4]);
        data[drops_at + count * 4..drops_at + count * 4 + 23].copy_from_slice(&values(0.));
        draw(bridge, self.drops, count, drops_at, 20.);
        if enhanced {
            let mist_at = drops_at + self.data.capacity * 4 + 23;
            let data = &mut bridge.r.effects.data;
            data[mist_at..mist_at + MIST * 4].copy_from_slice(&self.seeds[..MIST * 4]);
            data[mist_at + MIST * 4..mist_at + MIST * 4 + 23].copy_from_slice(&values(1.));
            draw(bridge, self.mist, MIST, mist_at, 20.);
            // The splashes: where and when each landed, its surface's
            // normal, and which of a pair it is (ring or droplet).
            let impacts_at = mist_at + MIST * 4 + 23;
            let impacts = &self.state.impacts;
            let data = &mut bridge.r.effects.data;
            data[impacts_at..impacts_at + IMPACTS * 4].copy_from_slice(&impacts.locations);
            data[impacts_at + IMPACTS * 4..impacts_at + IMPACTS * 7].copy_from_slice(&impacts.normals);
            for i in 0..IMPACTS {
                data[impacts_at + IMPACTS * 7 + i] = (i % 2) as f32;
            }
            data[impacts_at + IMPACTS * 8] = result[wr::IMPACT_TIME] as f32;
            draw(bridge, self.impacts, IMPACTS, impacts_at, 21.);
            // The sheets: one draw of three cylinders around the eye.
            let sheets_at = impacts_at + IMPACTS * 8 + 1;
            let list = [
                eye[0], eye[1], eye[2], result[wr::RAIN_TIME], d.wind[0], d.wind[1], d.color[0], d.color[1], d.color[2],
                d.velocity.mul_add(1.4, 0.).max(6.), 4., 9., 18., 1., cell, self.cover_size as f64,
            ];
            for (k, value) in list.into_iter().enumerate() {
                bridge.r.effects.data[sheets_at + k] = value as f32;
            }
            draw(bridge, self.sheets, 1, sheets_at, 19.);
        }
        bridge.r.effects.input[render::IN_DRAWS] = draws as f64;
    }
}

const NEAREST: &str = r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1003,"mag":1003,"anisotropy":1,"flip":false,"premultiply":false,"alignment":4,"mipmaps":false,"compare":null}"#;

// A square of one float per texel (RedFormat, FloatType).
fn cover_desc(size: usize) -> String {
    serde_json::json!({"width":size,"height":size,"depth":1,"target":glow::TEXTURE_2D,"format":1028,"dataType":1015,"srgb":false}).to_string()
}

// Read the same projection and view records that go to the renderer.
// Cover follows the base eye even when the world is drawn with two lenses.
pub(super) fn camera(out: &mut Camera, dt: f64, eye: [f64; 3], values: &[f64]) {
    out.dt = dt;
    out.position = eye;
    out.inverse.elements.copy_from_slice(&values[16..32]);
    out.world = out.inverse;
    out.world.invert();
    out.projection.elements.copy_from_slice(&values[..16]);
    out.fov = 2. * (1. / values[5]).atan().to_degrees();
    out.aspect = values[5] / values[0];
}

/// The already located pair, with one midpoint pose for card axes and sorting.
/// Preserve the runtime's separate eye rotations and off-axis projection terms.
pub(super) fn tracked_views(views: &[crate::scene::View; 2]) -> Stereo {
    use three::{Matrix4, Quaternion, Vector3};

    let mut rotations = [Quaternion::default(); 2];
    let eyes = std::array::from_fn(|i| {
        let values = &views[i].values;
        let mut projection = Matrix4::default();
        let mut inverse = Matrix4::default();
        inverse.from_array(values, 16);
        projection.from_array(values, 0).multiply(&inverse);
        let mut frustum = Frustum::default();
        frustum.set_from_projection_matrix(&projection);
        // A rigid eye's basis is in the rows of the view matrix.
        rotations[i].set_from_rotation_matrix(&inverse).normalize().conjugate();
        let position = Vector3::new(values[32], values[33], values[34]);
        let forward = Vector3::new(-values[18], -values[22], -values[26]);
        let right = Vector3::new(values[16], values[20], values[24]);
        let up = Vector3::new(values[17], values[21], values[25]);
        let rays = std::array::from_fn(|corner| {
            let x = if corner & 1 == 0 { -1. } else { 1. };
            let y = if corner & 2 == 0 { -1. } else { 1. };
            let mut ray = forward;
            ray.add_scaled_vector(&right, (x + values[8]) / values[0]);
            ray.add_scaled_vector(&up, (y + values[9]) / values[5]);
            ray
        });
        Eye { position, forward, rays, frustum }
    });
    let [mut rotation, right] = rotations;
    rotation.slerp(&right, 0.5);
    let mut center = eyes[0].position;
    center.lerp(&eyes[1].position, 0.5);
    let mut world = Matrix4::default();
    world.make_rotation_from_quaternion(&rotation).set_position_v3(&center);
    Stereo { eyes, world }
}

/// The map's snow over the shared Snow state: flakes in a 5 m
/// box repeated through every grid cell in view, each flake's position and
/// turn in a small float texture, the cells in another, cut off under
/// roofs by the same kind of cover cache as the rain. Snow has one look.
/// Battlefront II Classic rain is the same field, each drop a streak along its motion.
pub struct Snow {
    phase: bfe_environment::SnowPhase,
    count: usize,
    box_limit: usize,
    size: f64,
    tint: [f64; 4],
    image: Option<usize>,
    batch: u32,
    // Source, sample and renderer id of the flakes', boxes' and cover's
    // textures.
    flakes: (u32, u32, u32),
    boxes: (u32, u32, u32),
    cover: (u32, u32, u32),
    // A tracked draw reads CPU heights. Keep any change until GL needs them.
    cover_dirty: bool,
    /// Off while the Enhanced rain draws in its place.
    pub shown: bool,
    at: usize,
    collision: Collision,
    world: u32,
    water: Option<bfe_sim::units::water::WaterState>,
    /// Frames the snow was drawn.
    pub frames: u64,
}

fn rgba_desc(width: usize, height: usize) -> String {
    serde_json::json!({"width":width,"height":height,"depth":1,"target":glow::TEXTURE_2D,"format":1023,"dataType":1015,"srgb":false}).to_string()
}

fn floats(gpu: &mut crate::resources::Resources, bridge: &mut Bridge, desc: &str, bytes: usize) -> Result<(u32, u32, u32), String> {
    let source = gpu.source(desc)?;
    gpu.source_pixels(source, &vec![0u8; bytes])?;
    let sample = gpu.sample(source, NEAREST)?;
    gpu.upload(sample)?;
    Ok((source, sample, bridge.r.core.add_texture(gpu.texture(sample)?)))
}

fn refresh(gpu: &mut crate::resources::Resources, bridge: &mut Bridge, texture: (u32, u32, u32), values: &[f32]) {
    let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    if gpu.source_pixels(texture.0, &bytes).is_ok() && gpu.upload(texture.1).is_ok() {
        if let Ok(gl) = gpu.texture(texture.1) {
            let _ = bridge.r.core.replace_sample_texture(texture.2 as usize, gl);
        }
    }
}

impl Snow {
    /// The authored image and active CPU streams backing the float textures.
    pub(crate) fn published(&self) -> Option<SnowData<'_>> {
        let snow = self.phase.snow.as_ref()?;
        Some(SnowData {
            batch: self.batch,
            image: self.image,
            cover: &snow.cover.heights[..snow.cover.cells()],
            flakes: &snow.flake_data,
            boxes: &snow.box_data,
        })
    }

    /// Both games use the field for snow. Only Battlefront II uses it for rain.
    pub fn new(
        content: &mut BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
        gpu: &mut crate::resources::Resources,
        collision: Collision,
        world: u32,
        at: usize,
    ) -> Result<Option<Self>, String> {
        let weather = content.map["weather"].clone();
        let p = &weather["precipitation"];
        if !uses_flake_field(content.family, p) {
            return Ok(None);
        }
        let (mut phase, recipe) = bfe_environment::admission::snow(&weather);
        use bfe_environment::layout::snow_config as sc;
        let count = phase.config[sc::COUNT] as usize;
        let box_limit = phase.config[sc::BOX_LIMIT] as usize;
        let _ = recipe;
        if !p["Type"][0].as_str().is_some_and(|t| t.eq_ignore_ascii_case("quads")) {
            if let Some(field) = phase.snow.as_mut() {
                // StreakLength counts frames of the original's thirty a second.
                field.rain(number(p, "StreakLength", 1.) / 30., number(p, "CameraCrossVelocityScale", 1.), number(p, "CameraAxialVelocityScale", 1.));
            }
        }
        let color = p["Color"].as_array().map_or([192., 192., 192., 160.], |c| std::array::from_fn(|i| c.get(i).and_then(|v| v.as_f64()).unwrap_or(255.)));
        // Its flake texture, from the map's textures; none draws plain quads.
        let image = p["Texture"][0]
            .as_str()
            .and_then(|name| content.texture_paths.get(&name.to_lowercase()).cloned())
            .and_then(|path| content.textures.load(&path).ok());
        let map = match image.and_then(|image| textures.get(image).copied()) {
            Some(texture) => texture,
            // Without a picture of its own it is plain, not in whichever one was bound last.
            None => {
                let white = floats(gpu, bridge, &rgba_desc(1, 1), 16)?;
                refresh(gpu, bridge, white, &[1.; 4]);
                white.2
            }
        } as i32;
        let shadows = bridge.shadow_cascades() > 0;
        let flakes = floats(gpu, bridge, &rgba_desc(count, 2), count * 2 * 16)?;
        let boxes = floats(gpu, bridge, &rgba_desc(box_limit, 1), box_limit * 16)?;
        let cover = floats(gpu, bridge, &cover_desc(16), 16 * 16 * 4)?;
        let batch = bridge.effect_batch(layout::SNOW as u32, 0, shadows, map, (count * box_limit) as u32, -1, &[flakes.2 as i32, boxes.2 as i32, cover.2 as i32])?;
        bridge.fx_reserve((at + 16) as u32);
        Ok(Some(Self {
            phase,
            count,
            box_limit,
            size: number(p, "ParticleSize", 0.02),
            tint: [color[0] / 255., color[1] / 255., color[2] / 255., color[3] / 255.],
            image,
            batch,
            flakes,
            boxes,
            cover,
            cover_dirty: false,
            shown: true,
            at,
            collision,
            world,
            water: super::water::new(content),
            frames: 0,
        }))
    }

    pub fn end(&self) -> usize {
        self.at + 16
    }

    /// Advance the single flake field and cover cache even on a skipped draw.
    pub(super) fn advance(&mut self, dt: f64, eye: [f64; 3], values: &[f64]) {
        use bfe_environment::layout::snow_result as sr;
        if !self.shown {
            return;
        }
        camera(&mut self.phase.camera, dt, eye, values);
        let forward = self.phase.camera.world.elements;
        let (collision, world_id, water) = (&self.collision, self.world, &self.water);
        let mut height = |x: f64, y: f64, z: f64| {
            let ray = bfe_sim::collision::Ray { ox: x, oy: y, oz: z, dx: 0., dy: -1., dz: 0. };
            let floor = collision.borrow_mut().ray_hit(world_id, ray, 512., -1).map_or(-100000., |(_, h)| h.py);
            water.as_ref().filter(|w| w.over(x, z)).map_or(floor, |w| floor.max(w.level()))
        };
        let Some(snow) = self.phase.snow.as_mut() else { return };
        snow.forward = [-forward[8], -forward[9], -forward[10]];
        snow.advance(dt, eye, &mut height, &mut self.phase.result);
        self.cover_dirty |= self.phase.result[sr::CHANGED] != 0.;
    }

    pub(super) fn gather(&mut self, views: Option<&Stereo>, first: bool, gpu: &mut crate::resources::Resources, bridge: &mut Bridge) {
        use bfe_environment::layout::snow_result as sr;
        if !self.shown {
            return;
        }
        let Some(snow) = self.phase.snow.as_mut() else { return };
        snow.gather(&self.phase.camera, views, &mut self.phase.result);
        let result = &self.phase.result;
        if views.is_none() && self.cover_dirty {
            refresh(gpu, bridge, self.cover, &snow.cover.heights[..snow.cover.cells()]);
            self.cover_dirty = false;
        }
        let boxes = (result[sr::BOXES] as usize).min(self.box_limit);
        if result[sr::VISIBLE] == 0. || boxes == 0 {
            return;
        }
        // The headset consumes the CPU slices directly. A GL fallback
        // gathers the base view and refreshes both textures there.
        if views.is_none() {
            refresh(gpu, bridge, self.flakes, &snow.flake_data);
            refresh(gpu, bridge, self.boxes, &snow.box_data);
        }
        let list = [
            self.count as f64, self.size,
            result[sr::CAMERA_RIGHT], result[sr::CAMERA_RIGHT + 1], result[sr::CAMERA_RIGHT + 2],
            result[sr::CAMERA_UP], result[sr::CAMERA_UP + 1], result[sr::CAMERA_UP + 2],
            self.tint[0], self.tint[1], self.tint[2], self.tint[3],
            snow.cover.cell, snow.cover.size as f64,
        ];
        for (k, value) in list.into_iter().enumerate() {
            bridge.r.effects.data[self.at + k] = value as f32;
        }
        let draws = bridge.r.effects.input[render::IN_DRAWS] as usize;
        if draws == render::MAX_DRAWS {
            return;
        }
        let instances = boxes * self.count;
        let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
        row.fill(0.);
        row[..6].copy_from_slice(&[render::KIND_BATCH as f64, self.batch as f64, instances as f64, 0., self.at as f64, instances as f64]);
        row[render::DRAW_KEY + 1] = 20.;
        row[render::DRAW_KEY + 5] = self.batch as f64;
        bridge.r.effects.input[render::IN_DRAWS] = (draws + 1) as f64;
        if first {
            self.frames += 1;
        }
    }
}

pub(crate) struct SnowData<'a> {
    pub batch: u32,
    pub image: Option<usize>,
    pub cover: &'a [f32],
    pub flakes: &'a [f32],
    pub boxes: &'a [f32],
}
