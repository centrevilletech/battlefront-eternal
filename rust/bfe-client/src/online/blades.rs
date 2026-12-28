//! Lightsabre blades (attachBlade): under a melee weapon's held hilt, from its authored fire point, two
//! strips along (0, 0.8, 0.5) in the hilt's frame, 0.943 m long, each turned to the camera about that axis: the
//! weapon's Texture 0.08 m to each side, and lightsabreglow 0.16 m to each side at opacity 100/255, both
//! additive. The textures lie along the blade, their rounded end at the tip.
use crate::render_bridge::Bridge;
use bfe_content::Value;
use bfe_content_native::BattleContent;
use bfe_render::{effect_layout as layout, effects as render};
use std::collections::BTreeMap;
use three::{Matrix4, Vector3};

/// Blades drawn in a frame, and the effect matrices they take (two strips each).
pub const BLADES: usize = 16;
pub const MATRICES: usize = BLADES * 2;
const GLOW_TEXTURE: &str = "lightsabreglow";
const AXIS: [f64; 3] = [0., 0.8, 0.5];
/// How far each strip reaches to each side of the blade. The original varies the
/// glow's between 0.12 and 0.2 every frame; this is the middle.
const CORE_SIDE: f64 = 0.08;
const GLOW_SIDE: f64 = 0.16;

struct Model {
    id: u32,
    values: Vec<f32>,
}
struct Blade {
    base: [f64; 3],
    core: Model,
    glow: Option<Model>,
}
#[derive(Default)]
struct Fields {
    projection: usize,
    diffuse: usize,
    opacity: usize,
    length: usize,
}
impl Fields {
    fn basic() -> Self {
        let mut fields = Self::default();
        for &(name, size) in layout::PRODUCERS[layout::ACTOR_BASIC].1 {
            let at = fields.length;
            fields.length += size as usize;
            match name {
                "projectionMatrix" => fields.projection = at,
                "diffuse" => fields.diffuse = at,
                "opacity" => fields.opacity = at,
                _ => {}
            }
        }
        fields
    }
}

// The effect list is shared by a frame's views. The actor index names a
// single posed hand for this presentation, including in a reflected view.
struct Strip {
    actor: usize,
    draw: usize,
    opacity: f64,
}
pub struct Blades {
    // By weapon registry id.
    blades: Vec<Option<Blade>>,
    fields: Fields,
    data: usize,
    matrices: usize,
    strips: Vec<Strip>,
}

fn melee(content: &BattleContent) -> Vec<(u16, String, [f64; 3])> {
    let Ok(defs) = content.defs() else { return vec![] };
    defs.weapons
        .iter()
        .filter(|w| w.record.get("base").and_then(Value::as_str) == Some("melee"))
        .filter_map(|w| {
            let texture = w.record.get("Texture").and_then(Value::as_str)?.to_string();
            let base = match &w.muzzle {
                Some(bfe_content::derived::Muzzle::Found(point)) => *point,
                Some(bfe_content::derived::Muzzle::Authored(Some(Value::Array(p)))) if p.len() >= 3 => {
                    [p[0].as_f64()?, p[1].as_f64()?, p[2].as_f64()?]
                }
                _ => return None,
            };
            Some((w.registry_id?, texture, base))
        })
        .collect()
}

/// A strip about its middle, `side` to each side of the blade: the shaft shows the
/// texture from a quarter in (the tip) to its end (the hilt), and the first quarter,
/// the rounded end, goes `side` past the tip.
fn strip(side: f64, length: f64) -> (String, Vec<f32>, [u32; 12]) {
    let (side, half) = (side as f32, (length / 2.) as f32);
    let vertices = [(half + side, 0.), (half, 0.25), (-half, 1.)]
        .into_iter()
        .flat_map(|(y, u)| [[-side, y, 0., 0., 0., 1., u, 0.], [side, y, 0., 0., 0., 1., u, 1.]])
        .flatten()
        .collect();
    let indices = [0, 2, 1, 2, 3, 1, 2, 4, 3, 4, 5, 3];
    let record = serde_json::json!({"kind":"model","parts":[{"vertexCount":6,"indexCount":indices.len()}]});
    (record.to_string(), vertices, indices)
}

/// The textures blades draw with, for the effects' texture set.
pub fn textures(content: &BattleContent) -> Vec<String> {
    let mut names: Vec<String> = melee(content).into_iter().map(|(_, texture, _)| texture).collect();
    if !names.is_empty() {
        names.push(GLOW_TEXTURE.into());
    }
    names
}

impl Blades {
    pub fn new(content: &BattleContent, bridge: &mut Bridge, textures: &[u32], images: &BTreeMap<String, usize>, data: usize, matrices: usize) -> Result<Self, String> {
        let mut out = Self {
            blades: Vec::new(),
            fields: Fields::basic(),
            data,
            matrices,
            strips: Vec::with_capacity(MATRICES),
        };
        let wanted = melee(content);
        if wanted.is_empty() {
            return Ok(out);
        }
        bridge.fx_reserve((data + MATRICES * out.fields.length) as u32);
        let length = (AXIS[0] * AXIS[0] + AXIS[1] * AXIS[1] + AXIS[2] * AXIS[2]).sqrt();
        let image = |name: &str| images.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or(-1, |(_, image)| textures[*image] as i32);
        let mut model = |bridge: &mut Bridge, side: f64, texture: i32| -> Result<Option<Model>, String> {
            let (record, vertices, indices) = strip(side, length);
            let Some(source) = bridge.actor_source(&record, &vertices, &indices)? else {
                return Ok(None);
            };
            let row = bridge.actor_effect(source, layout::ACTOR_BASIC as u32, false, false, texture, "{}")?;
            if bridge.actors.enabled() && row.len() == 4 + out.fields.length {
                bridge.blade_strip(row[0] as u32, source, texture as u32, [out.fields.diffuse, out.fields.opacity])?;
            }
            Ok((row.len() == 4 + out.fields.length).then(|| Model { id: row[0] as u32, values: row[4..].iter().map(|v| *v as f32).collect() }))
        };
        let glow_texture = image(GLOW_TEXTURE);
        for (id, texture, base) in wanted {
            let core_texture = image(&texture);
            // attachBlade draws nothing when the weapon's texture is missing.
            if core_texture < 0 {
                continue;
            }
            let Some(core) = model(bridge, CORE_SIDE, core_texture)? else { continue };
            let glow = if glow_texture >= 0 { model(bridge, GLOW_SIDE, glow_texture)? } else { None };
            if out.blades.len() <= id as usize {
                out.blades.resize_with(id as usize + 1, || None);
            }
            out.blades[id as usize] = Some(Blade { base, core, glow });
        }
        Ok(out)
    }

    pub fn end(&self) -> usize {
        self.data + MATRICES * self.fields.length
    }

    pub fn begin(&mut self) {
        self.strips.clear();
    }

    pub fn has(&self, weapon: usize) -> bool {
        self.blades.get(weapon).is_some_and(Option::is_some)
    }

    /// Keep the two model rows in their normal place before water and deferred
    /// weather. They start dark until a view actually submits the held model.
    pub fn reserve(
        &mut self,
        input: &mut [f64],
        data: &mut [f32],
        actor: usize,
        weapon: usize,
        camera: &[f64],
    ) {
        let Some(Some(blade)) = self.blades.get(weapon) else { return };
        let parts = [Some((&blade.core, 1.)), blade.glow.as_ref().map(|g| (g, 100. / 255.))];
        for (model, opacity) in parts.into_iter().flatten() {
            let draw = input[render::IN_DRAWS] as usize;
            let index = self.strips.len();
            if index == MATRICES || draw >= render::MAX_DRAWS {
                return;
            }
            let fields = &self.fields;
            let at = self.data + index * fields.length;
            let values = &mut data[at..at + fields.length];
            values.copy_from_slice(&model.values);
            for (slot, value) in values[fields.projection..fields.projection + 16].iter_mut().zip(&camera[..16]) {
                *slot = *value as f32;
            }
            values[fields.opacity] = 0.;
            let matrix_at = (self.matrices + index) * 16;
            let row = &mut input[render::DRAW_AT + draw * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
            row.fill(0.);
            row[..4].copy_from_slice(&[render::KIND_MODEL as f64, f64::from(model.id), matrix_at as f64, at as f64]);
            row[render::DRAW_KEY + 5] = (index + 1) as f64;
            input[render::IN_DRAWS] = (draw + 1) as f64;
            self.strips.push(Strip { actor, draw, opacity });
        }
    }

    /// Replaying a capture or drawing the main view after a mirror can hide
    /// a previously submitted hilt. Never append a second set of FX rows.
    pub fn begin_view(&self, data: &mut [f32]) {
        for index in 0..self.strips.len() {
            data[self.data + index * self.fields.length + self.fields.opacity] = 0.;
        }
    }

    /// The hilt's actual pose and near fade, after seat, camera and budget checks.
    pub fn place(
        &self,
        bridge: &mut Bridge,
        actor: usize,
        weapon: usize,
        hilt: &[f64; 16],
        eye: [f64; 3],
        fade: f64,
    ) {
        let Some(Some(blade)) = self.blades.get(weapon) else { return };
        let length = (AXIS[0] * AXIS[0] + AXIS[1] * AXIS[1] + AXIS[2] * AXIS[2]).sqrt();
        let axis = Vector3::new(AXIS[0] / length, AXIS[1] / length, AXIS[2] / length);
        // The blade group: the hilt's frame moved to the base point.
        let mut group = Matrix4 { elements: *hilt };
        let mut offset = Matrix4::default();
        offset.make_translation(blade.base[0], blade.base[1], blade.base[2]);
        group.multiply(&offset);
        let mut inverse = group.clone();
        inverse.invert();
        let mut camera_local = Vector3::new(eye[0], eye[1], eye[2]);
        camera_local.apply_matrix4(&inverse);
        let mut right = Vector3::default();
        right.cross_vectors(&axis, &camera_local);
        if right.length_sq() < 1e-18 {
            return;
        }
        right.normalize();
        let mut normal = Vector3::default();
        normal.cross_vectors(&right, &axis);
        normal.normalize();
        let mut local = Matrix4::default();
        local.make_basis(&right, &axis, &normal);
        local.set_position(axis.x * length / 2., axis.y * length / 2., axis.z * length / 2.);
        let mut world = group.clone();
        world.multiply(&local);
        let effects = &mut bridge.r.effects;
        self.write(actor, &world, fade, &mut effects.input, &mut effects.data, &mut effects.matrices);
    }

    fn write(
        &self,
        actor: usize,
        world: &Matrix4,
        fade: f64,
        input: &mut [f64],
        data: &mut [f32],
        matrices: &mut [f64],
    ) {
        for (index, strip) in self.strips.iter().enumerate().filter(|(_, s)| s.actor == actor) {
            if strip.draw >= input[render::IN_DRAWS] as usize {
                break;
            }
            let row = &mut input[render::DRAW_AT + strip.draw * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
            let matrix_at = (self.matrices + index) * 16;
            let at = self.data + index * self.fields.length;
            // A capture can replace the shared list with a shorter one.
            if row[0] != render::KIND_MODEL as f64 || row[2] != matrix_at as f64 || row[3] != at as f64 {
                continue;
            }
            row[render::DRAW_KEY + 2..render::DRAW_KEY + 5].copy_from_slice(&world.elements[12..15]);
            matrices[matrix_at..matrix_at + 16].copy_from_slice(&world.elements);
            data[at + self.fields.opacity] = (strip.opacity * (1. - fade)) as f32;
        }
    }
}

#[cfg(test)]
mod tests;
