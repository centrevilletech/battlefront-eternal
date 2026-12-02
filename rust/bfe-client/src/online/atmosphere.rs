//! The map's haze, drawn: the FogCloud band of big soft squares around the
//! camera and the dust, mist and cloud objects placed through the world
//! (Geonosis's blowing dust, Hoth's snow dust, Kamino's and Yavin's mist, the
//! clouds rolling below Rhen Var's citadel). `bfe-environment` steps them and
//! gathers the squares in view, far to near; this host gives it the camera
//! and the ground under the fog, and hands each texture's squares to the
//! effects pass as one instanced draw.

use super::replay::Collision;
use crate::render_bridge::Bridge;
use bfe_content_native::BattleContent;
use bfe_environment::layout::{atmosphere_stats as st, square_batch as sb, squares, view as v};
use bfe_render::{effect_layout as layout, effects as render};

// A batch's floats: each square's centre and size (4) and its turn and alpha
// (2), plane after plane, then the batch's tint (4) and the two axes its
// squares lie along (3 each).
const VALUES: usize = 10;
const BATCH_FLOATS: usize = squares::CAPACITY * 6 + VALUES;
// The squares draw among the transparent things in this order, as the haze
// always has: before the weather.
const ORDER: f64 = 10.;

pub struct Atmosphere {
    phase: bfe_environment::AtmospherePhase,
    // Each batch: its renderer id and its tint.
    batches: Vec<(u32, [f64; 4])>,
    at: usize,
    collision: Collision,
    world: u32,
    /// Squares drawn in the last frame: the fog's, then the placed clouds'.
    pub drawn: [usize; 2],
    /// Frames anything of the haze was drawn.
    pub frames: u32,
}

impl Atmosphere {
    /// None on a map with no FogCloud and no placed dust (or none whose
    /// texture the map carries).
    pub fn new(
        content: &mut BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
        collision: Collision,
        world: u32,
        at: usize,
    ) -> Result<Option<Self>, String> {
        let data = content.map["atmosphere"].clone();
        if !data.is_object() {
            return Ok(None);
        }
        let mut image = |name: Option<&str>| {
            name.and_then(|name| content.texture_paths.get(&name.to_lowercase()).cloned())
                .and_then(|path| content.textures.load(&path).ok())
                .and_then(|image| textures.get(image).copied())
        };
        let fog = image(data["fogCloud"]["texture"].as_str());
        // Each class draws its particles from a seed of its own name.
        let mut classes = Vec::new();
        let mut available = serde_json::Map::new();
        let mut maps = Vec::new();
        if let Some(defs) = data["dust"]["classes"].as_object() {
            for (name, def) in defs {
                let map = image(def["texture"].as_str());
                available.insert(name.clone(), map.is_some().into());
                classes.push(serde_json::json!([name, def]));
                maps.push((name.clone(), map));
            }
        }
        let (phase, recipe) = bfe_environment::admission::atmosphere(&serde_json::json!({
            "data": {"fogCloud": data["fogCloud"], "dust": {"classes": classes, "instances": data["dust"]["instances"]}},
            "available": available,
            "fog": fog.is_some(),
        }));
        let rows = recipe["batches"].as_array().cloned().unwrap_or_default();
        eprintln!(
            "map haze: fog band={} placed classes={} of {}",
            fog.is_some(),
            maps.iter().filter(|(_, map)| map.is_some()).count(),
            maps.len()
        );
        if rows.is_empty() {
            return Ok(None);
        }
        let shadows = bridge.shadow_cascades() > 0;
        let mut batches = Vec::with_capacity(rows.len());
        for row in &rows {
            let name = row["name"].as_str().unwrap_or("");
            let map = if name == "map-fog-cloud" {
                fog
            } else {
                maps.iter().find(|(class, _)| name.strip_prefix("map-dust-") == Some(class.as_str())).and_then(|(_, map)| *map)
            };
            let Some(map) = map else {
                return Err(format!("map haze {name} has no texture"));
            };
            let tint = std::array::from_fn(|i| row["tint"][i].as_f64().unwrap_or(1.));
            let batch = bridge.effect_batch(layout::SQUARE as u32, 0, shadows, map as i32, squares::CAPACITY as u32, -1, &[])?;
            batches.push((batch, tint));
        }
        bridge.fx_reserve((at + batches.len() * BATCH_FLOATS) as u32);
        Ok(Some(Self { phase, batches, at, collision, world, drawn: [0; 2], frames: 0 }))
    }

    pub fn end(&self) -> usize {
        self.at + self.batches.len() * BATCH_FLOATS
    }

    /// The frame: the clouds step, the squares in view are gathered and each
    /// batch with any is drawn. `camera` is the frame's projection, then
    /// view matrix.
    pub fn frame(&mut self, dt: f64, eye: [f64; 3], camera: &[f64], bridge: &mut Bridge) {
        let view = &mut self.phase.view;
        view[v::DT] = dt;
        let mut inverse = three::Matrix4::default();
        inverse.elements.copy_from_slice(&camera[16..32]);
        let mut world = inverse;
        world.invert();
        view[v::CAMERA..v::CAMERA + 16].copy_from_slice(&world.elements);
        view[v::INVERSE..v::INVERSE + 16].copy_from_slice(&inverse.elements);
        view[v::PROJECTION..v::PROJECTION + 16].copy_from_slice(&camera[..16]);
        view[v::FOV] = 2. * (1. / camera[5]).atan().to_degrees();
        view[v::ASPECT] = camera[5] / camera[0];
        view[v::POSITION..v::POSITION + 3].copy_from_slice(&eye);
        let (collision, world_id) = (&self.collision, self.world);
        // The ground under a point of the fog: the highest thing there (none: no square).
        let mut ground = |x: f64, z: f64| {
            let ray = bfe_sim::collision::Ray { ox: x, oy: 2000., oz: z, dx: 0., dy: -1., dz: 0. };
            collision.borrow_mut().ray_hit(world_id, ray, 4000., -1).map_or(f64::NAN, |(_, hit)| hit.py)
        };
        self.phase.update(&mut ground);
        let result = &self.phase.result;
        self.drawn = [result[st::FOG] as usize, result[st::DUST] as usize];
        let Some(atmosphere) = self.phase.atmosphere.as_ref() else {
            return;
        };
        let mut draws = bridge.r.effects.input[render::IN_DRAWS] as usize;
        let mut any = false;
        for (k, ((batch, tint), squares)) in self.batches.iter().zip(&atmosphere.batches).enumerate() {
            let count = squares.count.min(squares::CAPACITY);
            if count == 0 || draws == render::MAX_DRAWS {
                continue;
            }
            let at = self.at + k * BATCH_FLOATS;
            let data = &mut bridge.r.effects.data;
            data[at..at + count * 4].copy_from_slice(&squares.center[..count * 4]);
            data[at + count * 4..at + count * 6].copy_from_slice(&squares.spin[..count * 2]);
            let axes = &result[st::STRIDE + k * sb::STRIDE..];
            let values = tint.iter().chain(&axes[sb::AXIS_U..sb::AXIS_U + 3]).chain(&axes[sb::AXIS_V..sb::AXIS_V + 3]);
            for (slot, value) in data[at + count * 6..at + count * 6 + VALUES].iter_mut().zip(values) {
                *slot = *value as f32;
            }
            let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
            row.fill(0.);
            row[..6].copy_from_slice(&[render::KIND_BATCH as f64, *batch as f64, count as f64, 0., at as f64, squares::CAPACITY as f64]);
            row[render::DRAW_KEY + 1] = ORDER;
            row[render::DRAW_KEY + 5] = *batch as f64;
            draws += 1;
            any = true;
        }
        bridge.r.effects.input[render::IN_DRAWS] = draws as f64;
        self.frames = self.frames.wrapping_add(u32::from(any));
    }
}
