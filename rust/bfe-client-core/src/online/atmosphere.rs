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
use bfe_environment::common::Stereo;
use bfe_environment::layout::{atmosphere_stats as st, square_batch as sb, squares};
use bfe_render::{effect_layout as layout, effects as render};

#[cfg(test)]
mod headset;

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
    // Batch handle, original content image and tint. GL texture handles
    // can differ from content indices when a map has mirrored sky textures.
    batches: Vec<(u32, usize, [f64; 4])>,
    at: usize,
    collision: Collision,
    world: u32,
    /// The map's own near scene: where it starts to fade and where it ends.
    range: Option<[f64; 2]>,
    // Apply the authored fade only when the frame extends beyond it.
    fade: Option<[f64; 2]>,
    /// Squares drawn in the last frame: the fog's, then the placed clouds'.
    pub drawn: [usize; 2],
    /// Frames anything of the haze was drawn.
    pub frames: u32,
}

impl Atmosphere {
    pub(crate) fn published(&self) -> impl ExactSizeIterator<Item = (u32, usize)> + '_ {
        self.batches.iter().map(|&(batch, image, _)| (batch, image))
    }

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
                .and_then(|image| textures.get(image).map(|&map| (image, map)))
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
            let Some((image, map)) = map else {
                return Err(format!("map haze {name} has no texture"));
            };
            let tint = std::array::from_fn(|i| row["tint"][i].as_f64().unwrap_or(1.));
            let batch = bridge.effect_batch(layout::SQUARE as u32, 0, shadows, map as i32, squares::CAPACITY as u32, -1, &[])?;
            batches.push((batch, image, tint));
        }
        bridge.fx_reserve((at + batches.len() * BATCH_FLOATS) as u32);
        // Where the map's own near scene starts to fade and where it ends.
        let near = &content.map["distance"]["nearScene"];
        let range = near[1].as_f64().zip(near[3].as_f64()).filter(|(start, end)| start.is_finite() && end.is_finite() && *start >= 0. && *end > *start).map(|(start, end)| [start, end]);
        Ok(Some(Self { phase, batches, at, collision, world, range, fade: None, drawn: [0; 2], frames: 0 }))
    }

    pub fn end(&self) -> usize {
        self.at + self.batches.len() * BATCH_FLOATS
    }

    pub(super) fn advance(&mut self, dt: f64, eye: [f64; 3], camera: &[f64]) {
        super::weather::camera(&mut self.phase.camera, dt, eye, camera);
        if let Some(atmosphere) = &mut self.phase.atmosphere {
            atmosphere.advance(dt);
        }
        let fade = bfe_render::shader::FRAME_OFFSETS[bfe_render::shader::FRAME_MEMBERS.iter().position(|(name, _)| *name == "fade").expect("frame member")];
        self.fade = self.range.filter(|range| camera.len() > fade + 1 && camera[fade + 1] > range[1]);
    }

    /// Publish one shared batch per texture using the final drawing views.
    pub(super) fn gather(&mut self, views: Option<&Stereo>, first: bool, bridge: &mut Bridge) {
        let (collision, world_id) = (&self.collision, self.world);
        // The ground under a point of the fog: the highest thing there (none: no square).
        let mut ground = |x: f64, z: f64| {
            let ray = bfe_sim::collision::Ray { ox: x, oy: 2000., oz: z, dx: 0., dy: -1., dz: 0. };
            collision.borrow_mut().ray_hit(world_id, ray, 4000., -1).map_or(f64::NAN, |(_, hit)| hit.py)
        };
        let Some(atmosphere) = self.phase.atmosphere.as_mut() else { return };
        atmosphere.gather(&self.phase.camera, views, &mut ground, &mut self.phase.result);
        let result = &self.phase.result;
        self.drawn = [result[st::FOG] as usize, result[st::DUST] as usize];
        let mut draws = bridge.r.effects.input[render::IN_DRAWS] as usize;
        let mut any = false;
        for (k, ((batch, _, tint), squares)) in
            self.batches.iter().zip(&atmosphere.batches).enumerate()
        {
            let gathered = squares.count.min(squares::CAPACITY);
            if gathered == 0 || draws == render::MAX_DRAWS {
                continue;
            }
            let at = self.at + k * BATCH_FLOATS;
            let data = &mut bridge.r.effects.data;
            // The squares that draw, in their order; a square's turn and alpha wait past the last
            // centre's place until the count is known.
            let (spins, mut count) = (at + squares::CAPACITY * 4, 0);
            for i in 0..gathered {
                let (centre, mut alpha) = (&squares.center[i * 4..i * 4 + 4], squares.spin[i * 2 + 1]);
                if let Some([start, end]) = self.fade {
                    let depth = card_depth(&self.phase.camera.inverse.elements, views, centre);
                    let near = ((end - depth) / (end - start).max(1.)).clamp(0., 1.);
                    alpha *= (near * near) as f32;
                    if alpha < 0.002 {
                        continue;
                    }
                }
                data[at + count * 4..at + count * 4 + 4].copy_from_slice(centre);
                data[spins + count * 2] = squares.spin[i * 2];
                data[spins + count * 2 + 1] = alpha;
                count += 1;
            }
            if count == 0 {
                continue;
            }
            data.copy_within(spins..spins + count * 2, at + count * 4);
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
        self.frames = self.frames.wrapping_add(u32::from(first && any));
    }
}

// The nearer tracked depth preserves a card that still contributes to
// one eye at the map's fade boundary. The shader applies each lens's fade.
fn card_depth(view: &[f64; 16], views: Option<&Stereo>, centre: &[f32]) -> f64 {
    let p = three::Vector3::new(f64::from(centre[0]), f64::from(centre[1]), f64::from(centre[2]));
    if let Some(views) = views {
        views.eyes[0].depth(&p).min(views.eyes[1].depth(&p))
    } else {
        -(view[2] * p.x + view[6] * p.y + view[10] * p.z + view[14])
    }
}
