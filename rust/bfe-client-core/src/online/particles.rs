//! Native particle resources share EffectsPass's transparent list. Both the
//! ordnance owner and effect owner publish into these same retained batches.
use crate::{render_bridge::Bridge, resources::Resources};
use bfe_content_native::BattleContent;
use bfe_render::effects as render;
use serde_json::json;
use std::collections::BTreeMap;
/// Blending a model's colour over the target by its alpha (enabled, add, add,
/// source alpha, one minus source alpha; alpha one, one minus source alpha).
const ALPHA_BLEND: [u32; 7] = [1, glow::FUNC_ADD, glow::FUNC_ADD, glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA, glow::ONE, glow::ONE_MINUS_SRC_ALPHA];

/// How an effect's model particle blends. A 2005 model whose material blends by
/// alpha (the shield generator's glass tank) lays its texture over what is
/// behind it by that alpha; every other model, and every 2004 one, glows
/// additive (`glow`).
fn model_blend(family: bfe_content::GameFamily, material: &bfe_content_native::loader::Blend, glow: [u32; 7]) -> [u32; 7] {
    if matches!(family, bfe_content::GameFamily::Swbf2) && matches!(material, bfe_content_native::loader::Blend::Alpha) {
        ALPHA_BLEND
    } else {
        glow
    }
}

#[cfg(test)]
mod model_blend_tests {
    use bfe_content::GameFamily;
    use bfe_content_native::loader::Blend;

    #[test]
    fn a_2005_glass_model_blends_by_alpha_and_other_models_glow() {
        let glow = bfe_render::actor_effects::Policy::new(bfe_render::effect_layout::ACTOR_GLOW, false, false, -1, &Default::default()).unwrap().blend;
        assert_eq!(super::model_blend(GameFamily::Swbf2, &Blend::Alpha, glow), super::ALPHA_BLEND);
        assert_eq!(super::model_blend(GameFamily::Swbf2, &Blend::Additive, glow), glow);
        assert_eq!(super::model_blend(GameFamily::Swbf1, &Blend::Alpha, glow), glow);
        assert_ne!(glow, super::ALPHA_BLEND);
    }
}
mod haze;
mod refraction;
pub(crate) use refraction::copy_size as refraction_size;
mod trails;
#[cfg(all(test, target_os = "linux"))]
mod gl_tests;
// Eight solid colors distinguish every cell of a 4 by 2 sheet in the
// OpenGL and wgpu readbacks. Each cell contains four by four texels.
#[cfg(test)]
pub(crate) fn atlas_color(cell: usize) -> [u8; 4] {
    [(cell & 1) as u8 * 255, ((cell >> 1) & 1) as u8 * 255, ((cell >> 2) & 1) as u8 * 255, 255]
}
#[cfg(test)]
pub(crate) fn atlas_pixels() -> Vec<u8> {
    (0..128).flat_map(|i| atlas_color(i % 16 / 4 + i / 64 * 4)).collect()
}
const CAPACITY: usize = 1024;
// All particles in a Battlefront II mission may share one material.
const MISSION_CAPACITY: usize = 4096;
// The larger (2004) effect pool, one drop-shadow batch and at most a core
// plus two glow strips for each local or replicated round. An Enhanced
// capsule replaces those three strips. Sniper streaks have their own pool.
pub(crate) const SORT_ROWS: usize = {
    use bfe_presentation::ordnance_layout::ordnance_limits as limits;
    16384 + MISSION_CAPACITY + 3 * (limits::RECORDS + limits::NET_SLOTS)
        + bfe_presentation::sniper_layout::sniper_limits::STREAKS
};
// The 2004 game's drop shadow under a soldier: a blurred standing figure, head at the image's top row.
const DROP_SHADOW_TEXTURE: &str = "player_shadow";
// The figure fills the image from about 12% to 88% of its height; its feet are at 88%.
const DROP_SHADOW_FEET: f64 = 0.88;
const DROP_SHADOW_FIGURE: f64 = 0.76;
const DROP_SHADOW_OPACITY: f32 = 0.6;
// Model particles drawn in one frame, each part of a model counting one.
pub(super) const MODEL_DRAWS: usize = 256;
// A particle recipe names existing renderer programs and one texture.
// CPU effects, analytic effects and ordnance quads have distinct attribute
// layouts even when they name the same image. The complete key below keeps
// those material/resource identities separate without live string lookup.
pub struct Recipe {
    pub image: usize,
    pub analytic: bool,
    pub bolt: bool,
    pub additive: bool,
}
impl Recipe {
    // The bolt shader boosts RGB before blending. An alpha-composited
    // core already carries the texture's full colour and coverage.
    pub(crate) fn boosted_bolt(&self) -> bool {
        self.bolt && self.additive
    }
}
/// RGB pictures decode with opaque alpha. Applying source-over to one
/// would paint the whole quad, including any black background. Check once
/// per loaded picture, including custom packs without a change record.
#[derive(Default)]
pub(crate) struct Coverage(BTreeMap<usize, bool>);

impl Coverage {
    pub(crate) fn varies(&mut self, textures: &bfe_content_native::textures::Library, image: usize) -> bool {
        *self.0.entry(image).or_insert_with(|| {
            textures.cpu_pixels(image).is_ok_and(|pixels| varying_alpha(&pixels))
        })
    }
}

fn varying_alpha(pixels: &[u8]) -> bool {
    pixels.as_chunks::<4>().0.split_first()
        .is_some_and(|(first, rest)| rest.iter().any(|pixel| pixel[3] != first[3]))
}

pub struct Prepared {
    pub recipes: Vec<Recipe>,
    keys: BTreeMap<(usize, bool, bool, bool), usize>,
    pub effect_batches: Vec<Option<usize>>,
    // The model each GEOMETRY definition draws its particles with.
    pub effect_models: Vec<Option<String>>,
    pub textures: BTreeMap<String, usize>,
    // The batch of the soldiers' drop shadows (`player_shadow`), when the content has it.
    pub drop_shadow: Option<usize>,
}
impl Prepared {
    pub fn new(content: &mut BattleContent) -> Result<Self, String> {
        let mut prepared = Self::new_shared(content)?;
        if content.content.battle.family == bfe_content::GameFamily::Swbf2 {
            super::combat::swbf2::load_round_textures(content, &mut prepared)?;
        }
        Ok(prepared)
    }
    fn new_shared(content: &mut BattleContent) -> Result<Self, String> {
        let defs = content.defs()?;
        let mut names = vec!["lightglow".to_string()];
        for (_, d) in &defs.registry.combat {
            if let Some(name) = d.get("LaserTexture").and_then(bfe_content::Value::as_str) {
                names.push(name.into());
            }
        }
        // The arc caster's ribbons draw with a texture of their own.
        names.extend(super::lightning::definitions(content).into_iter().map(|(_, _, texture)| texture));
        // A droideka's shield bubble may carry a field texture.
        names.extend(super::shields::textures(content));
        // The command posts' holograms: their flare and the logos' texture.
        names.extend(super::holograms::textures(content));
        // Lightsabre blades: each melee weapon's texture and the glow.
        names.extend(super::blades::textures(content));
        // The Enhanced steam's wisps (steam.rs).
        names.push("thicksmoke2".into());
        // The Enhanced fountains' foam (fountains.rs).
        names.push("waterfoam1".into());
        // The soldiers' drop shadows while the sun casts none (drop_shadows).
        names.push(DROP_SHADOW_TEXTURE.into());
        // The map's snowflake, which the snow draws (weather.rs).
        if let Some(name) = content.map["weather"]["precipitation"]["Texture"][0].as_str() {
            names.push(name.into());
        }
        for (_, effects) in &content.effects {
            for d in effects.descriptor["definitions"].as_array().into_iter().flatten() {
                if let Some(name) = d["geometry"]["texture"].as_str() {
                    names.push(name.into());
                }
            }
        }
        // Resolve every effect and ordnance texture while loading. Optional
        // absent textures retain a missing handle; a displayed event never
        // starts file I/O or constructs a texture. Shared images use one
        // TextureLibrary entry and one subsequent GPU upload.
        let mut textures = BTreeMap::new();
        for name in names {
            if textures.contains_key(&name) {
                continue;
            }
            if let Some(path) = content.texture_paths.get(&name.to_lowercase()) {
                textures.insert(name, content.textures.load(path)?);
            }
        }
        let mut prepared = Self { recipes: vec![], keys: BTreeMap::new(), effect_batches: vec![], effect_models: vec![], textures, drop_shadow: None };
        prepared.drop_shadow = prepared.textures.get(DROP_SHADOW_TEXTURE).copied().map(|image| prepared.batch(image, false, false, false));
        if let Some((_, effects)) = content.effects.iter().find(|(n, _)| n == "battle") {
            let mut missing = std::collections::BTreeSet::new();
            for (index, d) in effects.descriptor["definitions"].as_array().into_iter().flatten().enumerate() {
                let name = d["geometry"]["texture"].as_str().unwrap_or("");
                let batch =
                    prepared.textures.get(name).copied().map(|image| {
                        prepared.batch(image, d["gpu"].as_bool().unwrap_or(false), false, d["geometry"]["blend"] == "additive")
                    });
                prepared.effect_batches.push(batch);
                if batch.is_none() && !name.is_empty()
                    && matches!(d["geometry"]["type"].as_str(), Some("particle" | "animated" | "spark" | "billboard" | "trail"))
                    && missing.insert(name)
                {
                    eprintln!("fx: definition {index} has no drawable texture {name:?} in this mission");
                }
                // a GEOMETRY particle draws its model, never a quad.
                let model = (d["geometry"]["type"] == "geometry").then(|| d["geometry"]["model"].as_str()).flatten();
                prepared.effect_models.push(model.map(str::to_string));
            }
        }
        Ok(prepared)
    }
    // batches by geometry layout and blend state as well as map.
    // Deduplicating only the image would pair analytic tracks with CPU quads,
    // or additive bolts with alpha particles. This lookup is cold admission;
    // runtime publications carry the resulting fixed batch handle.
    pub fn batch(&mut self, image: usize, analytic: bool, bolt: bool, additive: bool) -> usize {
        let key = (image, analytic, bolt, additive);
        if let Some(id) = self.keys.get(&key) {
            return *id;
        }
        let id = self.recipes.len();
        self.keys.insert(key, id);
        self.recipes.push(Recipe { image, analytic, bolt, additive });
        id
    }
    pub fn ordnance(&mut self, name: &str) -> Option<usize> {
        self.textures.get(name).copied().map(|image| self.batch(image, false, true, true))
    }
    pub fn bolt_core(&mut self, name: &str) -> Option<usize> {
        self.textures.get(name).copied().map(|image| self.batch(image, false, true, false))
    }
    // Keep the shared glow and all alpha cores together, in admission order.
    // This remains the tie break within a span between smoke particles.
    fn bolt_layers(&self) -> Vec<usize> {
        let mut layers: Vec<_> = self.recipes.iter().enumerate()
            .filter_map(|(i, r)| (r.bolt && !r.additive).then_some(i))
            .collect();
        if layers.is_empty() {
            return layers;
        }
        if let Some(&glow) = self.textures.get("lightglow")
            .and_then(|&image| self.keys.get(&(image, false, true, true))) {
            layers.insert(0, glow);
        }
        layers
    }
    pub async fn admit(
        self,
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
        resources: &mut Resources,
    ) -> Result<Particles, String> {
        let mut materials = (content.content.battle.family == bfe_content::GameFamily::Swbf2)
            .then(|| refraction::materials(content, &self));
        let mut hazes = (content.content.battle.family == bfe_content::GameFamily::Swbf2)
            .then(|| haze::materials(content, &self));
        let mut particles = self.admit_shared(content, bridge, textures, resources).await?;
        // Keep the CPU rows for each eye. GL's copy commands and half-float
        // capability only describe the window context, not the wgpu device.
        if particles.modern.is_some() {
            for m in materials.take().into_iter().flatten() {
                particles.distortion(m.definition, Distortion { haze: false, image: m.image, settings: m.settings });
            }
            if let Some(hot) = hazes.take() {
                // All hot air shares the first material and a single field, like Haze::new.
                for m in &hot {
                    particles.distortion(m.definition, Distortion { haze: true, image: hot[0].image, settings: hot[0].settings });
                }
            }
            bridge.fx_reserve(particles.words as u32);
        }
        if let Some(materials) = materials.filter(|v| !v.is_empty()) {
            match refraction::Refraction::new(&materials, &mut particles, textures, resources, bridge) {
                Ok(pass) => particles.refraction = Some(pass),
                Err(render::WarmError::Device(reason)) => return Err(reason),
                Err(render::WarmError::Unavailable(reason)) => {
                    // The fallback must not draw a distortion mask as an opaque sprite.
                    render::begin_particle_setup(&bridge.r.core.gl)?;
                    eprintln!("Particle refraction is left out: {reason}");
                    for m in &materials {
                        particles.effect_batches[m.definition] = None;
                    }
                }
            }
        }
        if let Some(hazes) = hazes.filter(|v| !v.is_empty()) {
            let made = if haze::supported(resources) {
                haze::Haze::new(&hazes, &mut particles, textures, resources, bridge)
            } else {
                Err(render::WarmError::from("this display has no half-float colour targets"))
            };
            match made {
                Ok(haze) => particles.haze = Some(haze),
                // The hot air is then not drawn; nothing else of the battle depends on it.
                Err(render::WarmError::Device(reason)) => return Err(reason),
                Err(render::WarmError::Unavailable(reason)) => {
                    render::begin_particle_setup(&bridge.r.core.gl)?;
                    eprintln!("Heat haze is left out: {reason}");
                    haze::leave_out(&hazes, &mut particles);
                }
            }
        }
        if content.content.battle.family == bfe_content::GameFamily::Swbf2 {
            if let Some((_, library)) = content.effects.iter().find(|(name, _)| name == "battle") {
                let defs = library.descriptor["definitions"].as_array().unwrap();
                if defs.iter().any(|d| d["geometry"]["type"] == "trail") {
                    particles.trails = defs.iter().map(|d| d["geometry"]["type"] == "trail").collect();
                }
            }
        }
        Ok(particles)
    }
    async fn admit_shared(
        self,
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
        resources: &mut Resources,
    ) -> Result<Particles, String> {
        let capacity = if content.content.battle.family == bfe_content::GameFamily::Swbf2 {
            MISSION_CAPACITY
        } else {
            CAPACITY
        };
        let shadow_cascades = bridge.shadow_cascades();
        let effects = content.effects.iter().find(|(n, _)| n == "battle").map(|(_, e)| e).ok_or("missing effect library")?;
        render::begin_particle_setup(&bridge.r.core.gl)?;
        let bytes = effects.gpu_tracks.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<_>>();
        let source=resources.source(&json!({"width":effects.gpu_size[0],"height":effects.gpu_size[1],"depth":1,"target":glow::TEXTURE_2D,"format":1023,"dataType":1015,"srgb":false}).to_string())?;
        resources.source_pixels(source, &bytes)?;
        let sample=resources.sample(source,r#"{"wrapS":1001,"wrapT":1001,"wrapR":1001,"min":1003,"mag":1003,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#)?;
        resources.upload(sample)?;
        resources.release_pixels(source)?;
        let tracks = bridge.r.core.add_texture(resources.texture(sample)?);
        let owner = bridge.fx_add_owner(tracks, effects.gpu_size[1] as f32);
        bridge.r.effects.prepare_owner(&mut bridge.r.core, owner, 1024);
        render::check_warm_errors(&bridge.r.core.gl)?;
        let mut batches = Vec::new();
        let mut words = 1024 * 12;
        let swbf2 = content.content.battle.family == bfe_content::GameFamily::Swbf2;
        let (mut swbf2_cpu, mut swbf2_analytic) = (None, None);
        let mut modern = bridge.actors.enabled().then(|| {
            Box::new(crate::graphics::particles::Frame::new(swbf2, &effects.gpu_tracks))
        });
        if modern.is_none() {
            bridge.r.effects.particle_order = render::particle_order::Order::new(&effects.gpu_tracks, SORT_ROWS)
                .with_near_fade(swbf2);
        }
        let bolt_layers = self.bolt_layers();
        for recipe in self.recipes {
            // Between complete materials the window can safely present its
            // loading screen. All bindings must be re-established afterwards.
            if crate::loading_work::checkpoint().await {
                bridge.r.core.state.reset();
                render::begin_particle_setup(&bridge.r.core.gl)?;
            }
            let key = if recipe.analytic {
                "effects/particle-analytic"
            } else if recipe.boosted_bolt() {
                "effects/particle-bolt"
            } else {
                "effects/particle-cpu"
            };
            let spec = bfe_render::programs::spec(key)?;
            let program = if swbf2 && !recipe.bolt {
                let slot = if recipe.analytic { &mut swbf2_analytic } else { &mut swbf2_cpu };
                match *slot {
                    Some(id) => id,
                    None => {
                        let id = swbf2_particle_program(bridge, spec)?;
                        *slot = Some(id);
                        id
                    }
                }
            } else {
                bridge.add_owned_program(key)?
            };
            let fields = if recipe.analytic {
                vec![("spawnPosition", 3), ("spawnVelocity", 3), ("spawnColor", 4), ("spawnShape", 4), ("spawnMeta", 4)]
            } else {
                vec![("iPosition", 3), ("iColor", 4), ("iShape", 4), ("iAxis", 3), ("iAxis2", 3), ("iFrame", 4)]
            };
            let mut attributes = Vec::new();
            for (name, size) in fields {
                attributes.extend([spec.attributes.iter().find(|(n, _)| *n == name).ok_or("missing particle attribute")?.1, size]);
            }
            let corner = spec.attributes.iter().find(|(n, _)| *n == "corner").ok_or("missing particle corner")?.1;
            let blend = [
                1,
                glow::FUNC_ADD,
                glow::FUNC_ADD,
                glow::SRC_ALPHA,
                if recipe.additive { glow::ONE } else { glow::ONE_MINUS_SRC_ALPHA },
                glow::ONE,
                if recipe.additive { glow::ONE } else { glow::ONE_MINUS_SRC_ALPHA },
            ];
            let handle = bridge.fx_add_batch(
                program,
                textures[recipe.image] as i32,
                &blend,
                corner,
                &attributes,
                if recipe.analytic { owner as i32 } else { -1 },
            );
            bridge.fx_batch_interleaved(handle);
            render::check_warm_errors(&bridge.r.core.gl)?;
            bridge.r.effects.prepare_batch(&bridge.r.core, handle, capacity)?;
            let stride = if recipe.analytic { 18 } else { 21 };
            let at = words;
            words += capacity * stride;
            batches.push(Batch { target: BatchTarget::Effect(handle), analytic: recipe.analytic, at, stride, capacity, count: 0, order: 0 });
            if let Some(frame) = &mut modern {
                frame.register(handle, recipe);
            } else {
                let kind = render::particle_order::Kind::sprite(recipe.analytic, recipe.bolt, recipe.additive);
                bridge.r.effects.particle_order.register(handle, kind);
            }
        }
        // glowModel: each model a GEOMETRY definition names, drawn
        // additive and double-sided with its first part's texture, tinted
        // by the particle. One renderer model serves every particle of a
        // part; a model the content lacks draws nothing.
        let shadows = shadow_cascades > 0;
        let mut fields = GlowFields::default();
        for &(name, size) in bfe_render::effect_layout::PRODUCERS[bfe_render::effect_layout::ACTOR_GLOW].1 {
            match name {
                "projectionMatrix" => fields.projection = fields.length,
                "diffuse" => fields.diffuse = fields.length,
                "opacity" => fields.opacity = fields.length,
                _ => {}
            }
            fields.length += size as usize;
        }
        let mut glows: Vec<(String, Glow)> = Vec::new();
        let mut effect_glows = Vec::new();
        // hands combat `glowModel("muzzleflash")` for the flash at a
        // held gun's muzzle: the same kind of model, listed last here.
        let flash = match content.content.battle.family {
            bfe_content::GameFamily::Swbf2 => content.visual_effects().get("muzzleModel")
                .and_then(bfe_content::Value::as_str).map(str::to_owned),
            bfe_content::GameFamily::Swbf1 => Some(FLASH.to_string()),
        };
        for name in self.effect_models.iter().chain([&flash]) {
            let Some(name) = name else {
                effect_glows.push(None);
                continue;
            };
            if let Some(known) = glows.iter().position(|(known, _)| known == name) {
                effect_glows.push(Some(known));
                continue;
            }
            let mut meshes = content.model_parts(name);
            // A map effect's model comes from the map's environment pack.
            if meshes.is_empty() {
                meshes = content.model_parts(&format!("environment/{name}"));
            }
            let Some(first) = meshes.first() else {
                effect_glows.push(None);
                continue;
            };
            let image = first.material.texture;
            let texture = image.map_or(-1, |t| textures[t] as i32);
            let policy = bfe_render::actor_effects::Policy::new(bfe_render::effect_layout::ACTOR_GLOW, shadows, false, texture, &Default::default())?;
            if policy.defaults.len() != fields.length {
                return Err("glow model values differ from the catalog".into());
            }
            let blend = model_blend(content.content.battle.family, &first.material.blend, policy.blend);
            let mut parts = Vec::new();
            for mesh in meshes {
                let model = bridge.fx_add_model(texture, &blend, 1, glow::LEQUAL, &policy.values, &bounds(&mesh.geometry));
                bridge.actors.admit_effect(model, &mesh.geometry, image, blend == ALPHA_BLEND, [fields.diffuse, fields.opacity]);
                for (key, side) in &policy.keys {
                    let program = bridge.add_owned_program(key)?;
                    let geometry = mesh.geometry.register(&mut bridge.r, key)?;
                    bridge.fx_model_pass(model, program, *side, geometry);
                }
                parts.push(model);
            }
            glows.push((name.clone(), Glow { parts, values: policy.defaults.iter().map(|v| *v as f32).collect() }));
            effect_glows.push(Some(glows.len() - 1));
        }
        let flash = effect_glows.pop().flatten();
        let model_at = words;
        words += MODEL_DRAWS * fields.length;
        bridge.fx_reserve(words as u32);
        Ok(Particles {
            modern,
            refraction: None,
            haze: None,
            trails: Vec::new(),
            batches,
            sequence: 0,
            bolt_layers,
            effect_batches: self.effect_batches,
            drop_shadow: self.drop_shadow,
            glows: glows.into_iter().map(|(_, glow)| glow).collect(),
            effect_glows,
            flash,
            fields,
            model_at,
            model_rows: Vec::with_capacity(MODEL_DRAWS),
            model_owners: Vec::with_capacity(MODEL_DRAWS),
            owner,
            words,
            epochs: vec![0.; 1024],
            dome_rows: Vec::with_capacity(MISSION_CAPACITY),
        })
    }
}
// The sphere three would cull a part by: its box's middle and the farthest
// vertex from it. Positions lead each 32-byte vertex.
fn bounds(geometry: &bfe_content_native::geometry::Geometry) -> [f64; 4] {
    let points: Vec<[f64; 3]> = geometry.buffers[0]
        .chunks_exact(32)
        .map(|v| std::array::from_fn(|axis| f32::from_le_bytes(v[axis * 4..axis * 4 + 4].try_into().unwrap()) as f64))
        .collect();
    let mut low = [f64::INFINITY; 3];
    let mut high = [f64::NEG_INFINITY; 3];
    for point in &points {
        for axis in 0..3 {
            low[axis] = low[axis].min(point[axis]);
            high[axis] = high[axis].max(point[axis]);
        }
    }
    let center: [f64; 3] = std::array::from_fn(|axis| if points.is_empty() { 0. } else { (low[axis] + high[axis]) / 2. });
    let radius = points.iter().map(|p| (0..3).map(|axis| (p[axis] - center[axis]).powi(2)).sum::<f64>().sqrt()).fold(0., f64::max);
    [center[0], center[1], center[2], radius]
}
// The model game.js draws at a held gun's muzzle when it fires.
const FLASH: &str = "muzzleflash";
// A model's renderer models, one a part, and the material values they
// start from.
struct Glow {
    parts: Vec<u32>,
    values: Vec<f32>,
}
// Where the live values sit in a glow model's material values.
#[derive(Default)]
struct GlowFields {
    projection: usize,
    diffuse: usize,
    opacity: usize,
    length: usize,
}
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Distortion {
    pub(crate) haze: bool,
    pub(crate) image: usize,
    pub(crate) settings: [f32; 2],
}
#[derive(Clone, Copy, PartialEq)]
enum BatchTarget {
    Effect(u32),
    Distortion(Distortion),
}
struct Batch {
    target: BatchTarget,
    analytic: bool,
    at: usize,
    stride: usize,
    capacity: usize,
    count: usize,
    // First-use order from one. Zero until first use.
    order: u32,
}
impl Batch {
    fn handle(&self) -> Option<u32> {
        match self.target {
            BatchTarget::Effect(handle) => Some(handle),
            BatchTarget::Distortion(_) => None,
        }
    }
    fn full(&self, dropped: &mut u32) -> bool {
        if self.count < self.capacity {
            return false;
        }
        if self.capacity == MISSION_CAPACITY {
            *dropped = dropped.saturating_add(1);
        }
        true
    }
    // ParticleRenderer.batch makes a batch the first time a
    // particle asks for it, and three draws transparent meshes that tie on
    // render order and depth in the order they were made. So a batch first
    // used earlier in the battle draws under one first used later: the
    // dirt an impact throws up sits under the blast's glow, not over it.
    fn reserve_order(&mut self, sequence: &mut u32) {
        if self.order == 0 {
            *sequence += 1;
            self.order = *sequence;
        }
    }
    fn add(&mut self, sequence: &mut u32) {
        self.reserve_order(sequence);
        self.count += 1;
    }
    fn add_quad(batches: &mut [Self], index: usize, sequence: &mut u32, layers: &mut Vec<usize>) {
        if batches[index].order == 0 && layers.contains(&index) {
            for i in layers.drain(..) {
                batches[i].reserve_order(sequence);
            }
        }
        batches[index].add(sequence);
    }
}
/// One position in the frame buffer, before sky translation. Replaying the
/// same frame for another camera always starts from the local coordinates.
struct DomeRow {
    at: usize,
    local: [f32; 3],
    follow: [f64; 2],
}

impl DomeRow {
    fn position(&self, eye: [f64; 3]) -> [f32; 3] {
        let [scale, height] = self.follow;
        let center = [eye[0], scale * eye[1] + (1. - scale) * height, eye[2]];
        std::array::from_fn(|k| (center[k] + f64::from(self.local[k])) as f32)
    }
}

#[test]
fn a_dome_sprite_tracks_the_eye_at_the_layers_height() {
    let row = DomeRow { at: 0, local: [3., 2., -7000.], follow: [0.25, 20.] };
    assert_eq!(row.position([100., 40., 5.]), [103., 27., -6995.]);
    assert_eq!(row.position([-100., 0., 50.]), [-97., 17., -6950.]);
}

pub struct Particles {
    dome_rows: Vec<DomeRow>,
    pub(crate) modern: Option<Box<crate::graphics::particles::Frame>>,
    pub(in crate::online) refraction: Option<refraction::Refraction>,
    // The Enhanced exhaust's heat haze, when the battle's craft have it.
    haze: Option<haze::Haze>,
    batches: Vec<Batch>,
    trails: Vec<bool>,
    sequence: u32,
    bolt_layers: Vec<usize>,
    pub effect_batches: Vec<Option<usize>>,
    drop_shadow: Option<usize>,
    glows: Vec<Glow>,
    effect_glows: Vec<Option<usize>>,
    // The muzzle flash's glow model, when the content has one.
    flash: Option<usize>,
    fields: GlowFields,
    // Where the frame's model values start in the effect data, and the
    // frame's model draws: renderer model, then the particle's position.
    model_at: usize,
    model_rows: Vec<(u32, [f64; 3])>,
    // Effect output index per model part that reached the world draw list.
    // Flashes added after finish are independent of these particle owners.
    pub(super) model_owners: Vec<usize>,
    owner: u32,
    pub words: usize,
    epochs: Vec<f64>,
}
impl Particles {
    fn distortion(&mut self, definition: usize, material: Distortion) {
        let target = BatchTarget::Distortion(material);
        let slot = self.batches.iter().rposition(|b| b.target == target).unwrap_or_else(|| {
            let capacity = if material.haze { haze::CAPACITY } else { MISSION_CAPACITY };
            let slot = self.batches.len();
            self.batches.push(Batch { target, analytic: false, at: self.words, stride: 21, capacity, count: 0, order: 0 });
            self.words += capacity * 21;
            slot
        });
        self.effect_batches[definition] = Some(slot);
    }

    /// Dedicated batches follow the ordinary ones. Only their live rows are
    /// exposed, in the same particle-cpu layout used by the GL shaders.
    pub(crate) fn distortions<'a>(&'a self, data: &'a [f32]) -> impl Iterator<Item = (Distortion, u32, &'a [[f32; 21]])> {
        self.batches.iter().rev().take_while(|b| b.handle().is_none()).filter_map(move |b| {
            let BatchTarget::Distortion(material) = b.target else { return None };
            if b.count == 0 { return None; }
            let rows = data.get(b.at..)?.as_chunks::<21>().0.get(..b.count)?;
            Some((material, b.order, rows))
        })
    }

    pub(crate) async fn warm_mission(&self, bridge: &mut Bridge, target: glow::Framebuffer, second_queue: bool) -> Result<(), render::WarmError> {
        let effects = self.batches.iter().filter(|b| b.handle().is_some());
        let count = effects.clone().count();
        if count == 0 { return Ok(()); }
        // The scene may have spent this display frame admitting models and shadows.
        crate::loading_work::idle().await;
        // The second driver queue (a context sharing the window's) only for a Battlefront II battle: once one has
        // existed the NVIDIA driver runs the window context's calls through its multi-context layer for the rest of
        // the battle, about 0.1 ms a frame on a Kamino battle, and a 2004 battle had none before.
        if second_queue {
            eprintln!("battle loading: preparing {count} particle batches");
            // Failure to create or draw on an optional worker need not defer
            // specialization to the first shot. The window owns these batches.
            if let Err(error) = crate::particle_worker::precache(bridge, self.batches.iter().filter_map(Batch::handle)).await {
                match error {
                    render::WarmError::Device(_) => return Err(error),
                    render::WarmError::Unavailable(reason) => {
                        eprintln!("battle loading: using the window for particle setup: {reason}");
                    }
                }
            }
        }
        let batches = self.batches.iter().filter_map(|b| Some((b.handle()?, b.at)));
        // The client log survives a driver exit. Record the boundary before
        // issuing GL work, including the wait after the final draw. Do not
        // flood the log with repeated fence polls.
        let mut stages = effects.enumerate().map(Some).chain(std::iter::once(None));
        let next = || {
            let stage = stages.next();
            async move {
                crate::loading_work::idle().await;
                match stage {
                    Some(Some((i, b))) if i == 0 || i + 1 == count || cfg!(target_os = "windows") => {
                        eprintln!("battle loading: window particle draw {}/{} (capacity={}, analytic={})",
                            i + 1, count, b.capacity, b.analytic);
                    }
                    Some(None) => eprintln!("battle loading: waiting for particle draws"),
                    _ => {}
                }
            }
        };
        bridge.r.effects.warm_particle_batches(&mut bridge.r.core, target, batches, next).await?;
        eprintln!("battle loading: particle draws complete");
        Ok(())
    }

    pub fn begin(&mut self, bridge: &mut Bridge) {
        for b in &mut self.batches {
            b.count = 0;
        }
        self.model_rows.clear();
        self.model_owners.clear();
        self.dome_rows.clear();
        // The draws that follow the first person arms start again too.
        bridge.r.view.input[bfe_render::view::IN_DRAWS] = 0.;
        bridge.r.effects.input[render::IN_DRAWS] = 0.;
        bridge.r.effects.input[render::IN_OWNERS] = 0.;
        // Hard-edged until `project` hears of the frame's depth copy.
        bridge.r.effects.input[render::IN_SOFT..render::IN_SOFT + 6].copy_from_slice(&render::NO_SCENE_DEPTH);
    }
    /// Without sun shadows, a drop shadow under each soldier standing at `feet`, as the 2004 game drew one: the
    /// figure image laid flat on the ground with its feet at his and its head away from the sun, as long as a
    /// 1.8 m figure's shadow at the sun's height (between 1.2 m and 2.6 m). `sun` is the sun's direction toward
    /// the scene, unit length.
    pub fn drop_shadows(&mut self, bridge: &mut Bridge, feet: &[[f64; 3]], sun: [f64; 3]) {
        let Some(batch) = self.drop_shadow else { return };
        if feet.is_empty() || bridge.shadow_cascades() > 0 {
            return;
        }
        for values in drop_shadow_quads(feet, sun) {
            self.quad(bridge, batch, &values);
        }
    }
    pub fn quad(&mut self, bridge: &mut Bridge, batch: usize, values: &[f32]) {
        let Some(b) = self.batches.get_mut(batch) else { return };
        if b.analytic || b.full(&mut bridge.r.effects.dropped_particle_rows) {
            return;
        }
        let at = b.at + b.count * b.stride;
        bridge.r.effects.data[at..at + 21].copy_from_slice(values);
        Batch::add_quad(&mut self.batches, batch, &mut self.sequence, &mut self.bolt_layers);
    }
    pub fn effects(&mut self, bridge: &mut Bridge, owner: &bfe_presentation::Presentation, indices: &[Option<usize>]) {
        if self.trails.is_empty() {
            self.write_effects::<false>(bridge, owner, indices);
        } else {
            self.write_effects::<true>(bridge, owner, indices);
        }
    }
    fn write_effects<const TRAILS: bool>(&mut self, bridge: &mut Bridge, owner: &bfe_presentation::Presentation, indices: &[Option<usize>]) {
        use bfe_presentation::layout::{draw as d, draw_kind as kind, effect as e, header as h};
        let count = (owner.header[h::EFFECTS] as usize).min(1024);
        for (i, row) in owner.effect_output.chunks_exact(e::STRIDE).take(count).enumerate() {
            let at = i * 12;
            let x = &mut bridge.r.effects.data[at..at + 12];
            for k in 0..3 {
                x[k] = row[e::POSITION + k] as f32;
            }
            x[3] = row[e::TINT] as f32;
            for k in 0..4 {
                x[4 + k] = row[e::QUATERNION + k] as f32;
            }
            let epoch = (row[e::TIME] / 256.).floor() * 256.;
            self.epochs[i] = epoch;
            x[8] = (row[e::TIME] - epoch) as f32;
            x[9] = row[e::SCALE] as f32;
        }
        if count > 0 {
            bridge.r.effects.input[render::IN_OWNERS] = 1.;
            bridge.r.effects.input[render::OWNER_AT..render::OWNER_AT + 4].copy_from_slice(&[self.owner as f64, 1024., count as f64, 0.]);
        }
        let mut previous = None;
        for row in owner.draws.chunks_exact(d::STRIDE).take(owner.header[h::DRAWS] as usize) {
            let definition = row[d::DEFINITION] as usize;
            if TRAILS {
                if self.trails.get(definition) == Some(&true) {
                    let point = trails::Point::read(row);
                    if let (Some(tail), Some(batch)) = (previous.replace(point), self.effect_batches[definition]) {
                        if let Some(quad) = point.connect(tail, row) {
                            self.quad(bridge, batch, &quad);
                        }
                    }
                    continue;
                }
                previous = None;
            }
            // drawModel: the model at the particle, turned by its
            // quaternion (the owner has already spun it about its own up),
            // scaled by its size, in its colour and opacity.
            if row[d::KIND] == kind::MODEL as f64 {
                let Some(glow) = self.effect_glows.get(definition).copied().flatten() else {
                    continue;
                };
                let mut matrix = three::Matrix4::default();
                matrix.compose(
                    &three::Vector3::new(row[d::POSITION], row[d::POSITION + 1], row[d::POSITION + 2]),
                    &three::Quaternion::new(row[d::TURN], row[d::TURN + 1], row[d::TURN + 2], row[d::TURN + 3]),
                    &three::Vector3::new(row[d::SIZE], row[d::SIZE], row[d::SIZE]),
                );
                let parts = self.model(bridge, glow, &matrix.elements, &row[d::COLOR..d::COLOR + 3], row[d::COLOR + 3]);
                self.model_owners.extend(parts.map(|_| row[d::EFFECT] as usize));
                continue;
            }
            let Some(batch) = self.effect_batches.get(definition).copied().flatten() else {
                continue;
            };
            let b = &mut self.batches[batch];
            if b.full(&mut bridge.r.effects.dropped_particle_rows) {
                continue;
            }
            let at = b.at + b.count * b.stride;
            let x = &mut bridge.r.effects.data[at..at + b.stride];
            if row[d::KIND] == kind::ANALYTIC as f64 {
                let slot = row[d::EFFECT] as usize;
                if slot >= count {
                    continue;
                }
                for k in 0..3 {
                    x[k] = row[d::POSITION + k] as f32;
                    x[3 + k] = row[d::VELOCITY + k] as f32;
                }
                for k in 0..4 {
                    x[6 + k] = row[d::COLOR + k] as f32;
                }
                x[10] = row[d::SIZE] as f32;
                x[11] = row[d::ROTATION] as f32;
                x[12] = row[d::SPIN] as f32;
                x[13] = 0.;
                x[14] = (row[d::BIRTH] - self.epochs[slot]) as f32;
                x[15] = row[d::LIFE] as f32;
                x[16] = slot as f32;
                x[17] = indices.get(definition).copied().flatten().unwrap_or(0) as f32;
            } else {
                for k in 0..3 {
                    x[k] = row[d::POSITION + k] as f32;
                    x[11 + k] = row[d::AXIS + k] as f32;
                    x[14 + k] = row[d::AXIS2 + k] as f32;
                }
                for k in 0..4 {
                    x[3 + k] = row[d::COLOR + k] as f32;
                    x[17 + k] = row[d::FRAME + k] as f32;
                }
                x[7] = row[d::SIZE] as f32;
                x[8] = row[d::ROTATION] as f32;
                // The shader's shape vector: half size, rotation, streak
                // length, shape (a spark is a streak of its length, a flat
                // billboard a quad on its two axes).
                x[9] = row[d::LENGTH] as f32;
                x[10] = row[d::SHAPE] as f32;
            }
            if let Some(def) = owner.content().definitions.get(definition) {
                if let Some(follow) = def.geometry.sky_follow {
                    // The fourth shape component is unused on analytic births.
                    // The CPU quad's shape (0, 1 or 2) fits below the same flag.
                    x[if b.analytic { 13 } else { 10 }] += 4.;
                    // A NoRegisterStep birth is emitter-relative and is turned
                    // by the GPU. Move its emitter, never the turned offset.
                    let target = if b.analytic && !def.register_step {
                        row[d::EFFECT] as usize * 12
                    } else {
                        at
                    };
                    let data = &bridge.r.effects.data;
                    let local = [data[target], data[target + 1], data[target + 2]];
                    self.dome_rows.push(DomeRow { at: target, local, follow });
                }
            }
            b.add(&mut self.sequence);
        }
    }
    // One glow model of the frame: each of its parts at `matrix`, in a
    // colour and an opacity. Returns the model rows it took, none once the
    // frame's rows are spent.
    fn model(&mut self, bridge: &mut Bridge, glow: usize, matrix: &[f64; 16], color: &[f64], opacity: f64) -> std::ops::Range<usize> {
        let first = self.model_rows.len();
        let glow = &self.glows[glow];
        for part in &glow.parts {
            let at = self.model_rows.len();
            if at == MODEL_DRAWS {
                break;
            }
            bridge.r.effects.matrices[at * 16..at * 16 + 16].copy_from_slice(matrix);
            let values = &mut bridge.r.effects.data[self.model_at + at * self.fields.length..][..self.fields.length];
            values.copy_from_slice(&glow.values);
            for k in 0..3 {
                values[self.fields.diffuse + k] = color[k] as f32;
            }
            values[self.fields.opacity] = opacity as f32;
            self.model_rows.push((*part, [matrix[12], matrix[13], matrix[14]]));
        }
        first..self.model_rows.len()
    }
    // The draw row of one model row, sorted by where the model is, as three
    // sorts a transparent mesh.
    fn model_draw(&self, bridge: &mut Bridge, draw: usize, at: usize) {
        let (model, position) = &self.model_rows[at];
        let row = &mut bridge.r.effects.input[render::DRAW_AT + draw * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
        row.fill(0.);
        row[..4].copy_from_slice(&[render::KIND_MODEL as f64, *model as f64, (at * 16) as f64, (self.model_at + at * self.fields.length) as f64]);
        row[render::DRAW_KEY + 2..render::DRAW_KEY + 5].copy_from_slice(position);
        row[render::DRAW_KEY + 5] = *model as f64;
    }
    /// updateFlashes: the muzzle flash model at `matrix`, in the
    /// weapon's flash colour. It is asked for after the frame's bodies are
    /// posed, when the particle draws are already listed, so it adds its
    /// own. False when there is no such model or no room left for it.
    pub fn flash(&mut self, bridge: &mut Bridge, matrix: &[f64; 16], color: &[f64], opacity: f64) -> bool {
        let Some(glow) = self.flash else {
            return false;
        };
        let rows = self.model(bridge, glow, matrix, color, opacity);
        let mut draws = bridge.r.effects.input[render::IN_DRAWS] as usize;
        let drawn = !rows.is_empty();
        for at in rows {
            if draws == render::MAX_DRAWS {
                break;
            }
            self.model_draw(bridge, draws, at);
            draws += 1;
        }
        bridge.r.effects.input[render::IN_DRAWS] = draws as f64;
        drawn
    }
    /// FirstPersonView.flash: the muzzle flash on the first person arms'
    /// gun. It is drawn with the arms, after them (the view pass's own
    /// draws), so the gun does not cover it as it covers the world's
    /// effects. False when there is no such model or no room for it.
    pub fn flash_view(&mut self, bridge: &mut Bridge, matrix: &[f64; 16], color: &[f64], opacity: f64) -> bool {
        use bfe_render::view;
        let Some(glow) = self.flash else {
            return false;
        };
        let rows = self.model(bridge, glow, matrix, color, opacity);
        let drawn = !rows.is_empty();
        for at in rows {
            let draws = bridge.r.view.input[view::IN_DRAWS] as usize;
            if draws == view::MAX_DRAWS {
                break;
            }
            let (model, _) = self.model_rows[at];
            let row = &mut bridge.r.view.input[view::IN_FIRST_DRAW + draws * view::DRAW..][..view::DRAW];
            row.fill(0.);
            row[view::D_PROGRAM] = bfe_render::actor_layout::kind::VIEW_MODEL as f64;
            row[view::D_GEOMETRY] = model as f64;
            row[view::D_RANGE] = (at * 16) as f64;
            row[view::D_RANGE + 1] = (self.model_at + at * self.fields.length) as f64;
            bridge.r.view.input[view::IN_DRAWS] = (draws + 1) as f64;
        }
        drawn
    }
    pub fn finish(&mut self, bridge: &mut Bridge) {
        let mut draws = 0;
        for b in &self.batches {
            let Some(handle) = b.handle() else { continue };
            if b.count == 0 || draws == render::MAX_DRAWS {
                continue;
            }
            let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
            row.fill(0.);
            row[..6].copy_from_slice(&[render::KIND_BATCH as f64, handle as f64, b.count as f64, 0., b.at as f64, b.capacity as f64]);
            row[render::DRAW_KEY + 1] = 10.;
            row[render::DRAW_KEY + 5] = b.order as f64;
            draws += 1;
        }
        let batches = draws;
        for at in 0..self.model_rows.len() {
            if draws == render::MAX_DRAWS {
                break;
            }
            self.model_draw(bridge, draws, at);
            draws += 1;
        }
        self.model_owners.truncate(draws - batches);
        bridge.r.effects.input[render::IN_DRAWS] = draws as f64;
    }
    /// The frame's camera for the model particles: their material reads the
    /// projection matrix (`camera`'s first sixteen values), which is known
    /// only once the frame's view is chosen.
    /// `soft` is the frame's size and its depth copy when the softParticles
    /// setting is on: the particle and arc shaders then
    /// fade against the scene's depth, which they turn into metres with the
    /// lens's near and far planes.
    /// The scene's depth goes over whatever the setting: the steam needs it.
    pub fn project(&self, bridge: &mut Bridge, camera: &[f64], eye: [f64; 3], soft: Option<(bool, [i32; 2], u32)>) {
        for row in &self.dome_rows {
            bridge.r.effects.data[row.at..row.at + 3].copy_from_slice(&row.position(eye));
        }
        if let Some((on, size, depth)) = soft {
            let (near, far) = (camera[14] / (camera[10] - 1.), camera[14] / (camera[10] + 1.));
            bridge.r.effects.input[render::IN_SOFT..render::IN_SOFT + 6]
                .copy_from_slice(&[on as u8 as f64, size[0] as f64, size[1] as f64, near, far, depth as f64]);
        }
        for at in 0..self.model_rows.len() {
            let values = &mut bridge.r.effects.data[self.model_at + at * self.fields.length + self.fields.projection..][..16];
            for (slot, value) in values.iter_mut().zip(camera) {
                *slot = *value as f32;
            }
        }
    }
}

/// The flat quads (particle-cpu's shape 2: position, two half axes) of drop shadows at `feet`, lifted 4 cm off the
/// ground they stand on.
fn drop_shadow_quads(feet: &[[f64; 3]], sun: [f64; 3]) -> impl Iterator<Item = [f32; 21]> + '_ {
    let flat = (sun[0] * sun[0] + sun[2] * sun[2]).sqrt();
    let away = if flat > 1e-3 { [sun[0] / flat, sun[2] / flat] } else { [0., 1.] };
    let length = if flat > 1e-3 && sun[1] < 0. { (1.8 * flat / -sun[1]).clamp(1.2, 2.6) } else { 1.2 };
    let side = length / DROP_SHADOW_FIGURE;
    let half = (side / 2.) as f32;
    let centre = (DROP_SHADOW_FEET - 0.5) * side;
    feet.iter().map(move |p| {
        let mut q = [0f32; 21];
        q[0] = (p[0] + away[0] * centre) as f32;
        q[1] = (p[1] + 0.04) as f32;
        q[2] = (p[2] + away[1] * centre) as f32;
        q[3..7].copy_from_slice(&[1., 1., 1., DROP_SHADOW_OPACITY]);
        q[7..11].copy_from_slice(&[1., 0., 0., 2.]);
        // First axis across the figure, second from its head toward its feet (the image's rows grow downward).
        q[11..14].copy_from_slice(&[-away[1] as f32 * half, 0., away[0] as f32 * half]);
        q[14..17].copy_from_slice(&[-away[0] as f32 * half, 0., -away[1] as f32 * half]);
        q[17..21].copy_from_slice(&[0., 0., 1., 1.]);
        q
    })
}

#[cfg(test)]
mod drop_shadow_tests {
    #[test]
    fn a_drop_shadow_lies_flat_with_its_feet_at_the_soldier_and_its_head_away_from_the_sun() {
        // Sun 45 degrees up, shining toward +x: the shadow runs toward +x and is 1.8 m long.
        let sun = [std::f64::consts::FRAC_1_SQRT_2, -std::f64::consts::FRAC_1_SQRT_2, 0.];
        let q: Vec<_> = super::drop_shadow_quads(&[[10., 2., -5.]], sun).collect();
        let q = q[0];
        assert_eq!(q[10], 2., "flat quad");
        assert!((q[1] - 2.04).abs() < 1e-5);
        let side = 1.8 / super::DROP_SHADOW_FIGURE;
        // The feet row (image row 88%, corner y = 0.76) lands on the soldier's feet.
        let feet_x = q[0] as f64 + q[14] as f64 * (2. * super::DROP_SHADOW_FEET - 1.);
        assert!((feet_x - 10.).abs() < 1e-4, "{feet_x}");
        // The head end lies down-sun (+x), the axes are horizontal and the quad is the figure's side long.
        assert!(q[14] < 0. && q[15] == 0. && q[12] == 0.);
        assert!(((q[14].abs() * 2.) as f64 - side).abs() < 1e-4);
        // A sun overhead still leaves a short shadow, and no direction is NaN.
        let q: Vec<_> = super::drop_shadow_quads(&[[0., 0., 0.]], [0., -1., 0.]).collect();
        assert!(q[0].iter().all(|v| v.is_finite()));
    }
}

// Battlefront II culls camera-facing particle sprites inside 1 m of the eye
// and fades their opacity linearly across one full sprite width past that
// plane (`2.0 * size`, since `size` is the quad's half-extent in the shader).
// Keep a single exit so every varying and `gl_Position` stays defined and
// finite on culled paths (including dummy warm-up draws on OpenGL ES 3.0).
pub(super) fn swbf2_near_fade_vertex(vertex: &str) -> Result<String, String> {
    let replace_once = |src: String, anchor: &str, body: &str| -> Result<String, String> {
        if src.matches(anchor).count() != 1 {
            return Err(format!("particle vertex shader missing anchor: {anchor}"));
        }
        Ok(src.replacen(anchor, body, 1))
    };
    const MV_ANCHOR: &str = "    vec4 mv = vec4(0.0, 0.0, 0.0, 1.0);";
    const BILLBOARD_ANCHOR: &str = "      mv = modelViewMatrix * vec4(iPosition, 1.0);";
    const OUTPUT_ANCHOR: &str = "    vUv = iFrame.xy + uv * iFrame.zw;
    vDepth = -mv.z;
    gl_Position = projectionMatrix * mv;
    // Draw against the clear depth behind opaque scenery, outside the near scene's fade.
    if (dome) {
      gl_Position.z = gl_Position.w;
      vSoftDistance = 0.0;
      vDepth = 0.0;
    }
    if (gl_Position == vec4(0.0)) {
      gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    }";

    let vertex = replace_once(
        vertex.to_owned(),
        MV_ANCHOR,
        "    vec4 mv = vec4(0.0, 0.0, 0.0, 1.0);\n    bool bfeCulled = false;",
    )?;
    let vertex = replace_once(
        vertex,
        BILLBOARD_ANCHOR,
        "      mv = modelViewMatrix * vec4(iPosition, 1.0);
         float nearDepth = -mv.z - 1.0;
         if (!(nearDepth > 0.0)) {
           bfeCulled = true;
         } else {
           float nearSpan = 2.0 * size;
           if (nearSpan > 0.0 && nearDepth < nearSpan) {
             vColor.a *= nearDepth / nearSpan;
           }
         }",
    )?;
    replace_once(
        vertex,
        OUTPUT_ANCHOR,
        "    if (bfeCulled) {
      vUv = vec2(0.0);
      vColor = vec4(0.0);
      vDepth = 0.0;
      vSoftDistance = 0.0;
      gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    } else {
      vUv = iFrame.xy + uv * iFrame.zw;
      vDepth = -mv.z;
      gl_Position = projectionMatrix * mv;
      // Draw against the clear depth behind opaque scenery, outside the near scene's fade.
      if (dome) {
        gl_Position.z = gl_Position.w;
        vSoftDistance = 0.0;
        vDepth = 0.0;
      }
      if (gl_Position == vec4(0.0)) {
        gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
      }
    }",
    )
}

/// A program a Battlefront II battle builds itself: what the program builder is handed for it.
pub struct BuiltProgram {
    pub name: &'static str,
    pub kind: bfe_render::shader::Kind,
    pub lamps: bool,
    pub vertex: String,
    pub fragment: String,
}

/// The programs a Battlefront II battle builds itself, from the catalog's particle programs and
/// its own stages (the near fade, the haze and its composite, the refraction). The shader
/// checks read them beside the catalog's (`render-smoke --dump-shaders`): a driver compiles
/// these too.
pub fn built_program_sources() -> Result<Vec<BuiltProgram>, String> {
    use bfe_render::{programs::{sources, spec}, shader::Kind};
    let mut built = Vec::new();
    for (name, key) in [("particle-cpu-2005", "effects/particle-cpu"), ("particle-analytic-2005", "effects/particle-analytic")] {
        let spec = spec(key)?;
        let (vertex, fragment) = sources(spec);
        built.push(BuiltProgram { name, kind: spec.kind, lamps: spec.lamps, vertex: swbf2_near_fade_vertex(&vertex)?, fragment });
    }
    let (vertex, _) = sources(spec("effects/particle-cpu")?);
    let effect = |name, vertex: String, fragment: &str| BuiltProgram { name, kind: Kind::Effect, lamps: false, vertex, fragment: fragment.to_owned() };
    built.push(effect("haze-particle", haze::haze_vertex(&vertex)?, include_str!("particles/haze.frag")));
    built.push(effect("haze-composite", include_str!("particles/haze_composite.vert").to_owned(), include_str!("particles/haze_composite.frag")));
    built.push(effect("refraction", refraction::refraction_vertex(&vertex)?, include_str!("particles/refraction.frag")));
    Ok(built)
}

fn swbf2_particle_program(
    bridge: &mut Bridge,
    spec: &bfe_render::programs::Spec,
) -> Result<u32, String> {
    let (vertex, fragment) = bfe_render::programs::sources(spec);
    let vertex = swbf2_near_fade_vertex(&vertex)?;
    let attributes: Vec<_> = spec.attributes.iter().map(|(n, l)| ((*n).to_owned(), *l)).collect();
    let uniforms: Vec<_> = spec.uniforms.iter().map(|(n, _)| (*n).to_owned()).collect();
    bridge.r.core.add_program_lamps(spec.kind, &vertex, &fragment, &attributes, &uniforms, spec.lamps)
}

#[cfg(test)]
fn near_eye_alpha(depth: f32, half_size: f32) -> f32 {
    let near = depth - 1.0;
    if near <= 0.0 {
        0.0
    } else {
        let span = 2.0 * half_size;
        if span > 0.0 && near < span {
            near / span
        } else {
            1.0
        }
    }
}

#[cfg(test)]
mod batch_capacity_tests {
    use super::*;

    #[test]
    fn opaque_rgb_and_flat_alpha_do_not_define_a_strip() {
        assert!(!varying_alpha(&[0, 0, 0, 255, 255, 0, 0, 255]));
        assert!(!varying_alpha(&[0, 0, 0, 128, 255, 0, 0, 128]));
        assert!(varying_alpha(&[0, 0, 0, 0, 255, 0, 0, 192]));
    }

    #[test]
    fn bolt_core_keeps_its_texture_at_unit_gain_separate_from_additive_glow_and_particles() {
        let mut prepared = Prepared {
            recipes: vec![], keys: BTreeMap::new(), effect_batches: vec![], effect_models: vec![],
            textures: BTreeMap::from([("shared".into(), 7)]), drop_shadow: None,
        };
        let particle = prepared.batch(7, false, false, false);
        let glow = prepared.ordnance("shared").unwrap();
        let core = prepared.bolt_core("shared").unwrap();
        assert_eq!(prepared.bolt_core("shared"), Some(core));
        assert_eq!(prepared.bolt_core("missing"), None);
        assert_eq!(prepared.recipes.len(), 3);
        assert_ne!(particle, core);
        assert_eq!(prepared.recipes[core].image, 7);
        assert!(!prepared.recipes[core].additive);
        assert!(!prepared.recipes[core].boosted_bolt());
        assert!(prepared.recipes[glow].additive);
        assert!(prepared.recipes[glow].boosted_bolt());
    }

    #[test]
    fn classic_glow_precedes_both_cores_regardless_of_first_use() {
        let mut prepared = Prepared {
            recipes: vec![], keys: BTreeMap::new(), effect_batches: vec![], effect_models: vec![],
            textures: BTreeMap::from([("a".into(), 3), ("b".into(), 4), ("lightglow".into(), 5)]), drop_shadow: None,
        };
        assert!(prepared.bolt_layers().is_empty());
        let a = prepared.bolt_core("a").unwrap();
        let glow = prepared.ordnance("lightglow").unwrap();
        let b = prepared.bolt_core("b").unwrap();
        let smoke = prepared.batch(6, false, false, false);
        let dust = prepared.batch(7, false, false, false);
        for order in [[a, glow, b], [glow, b, a], [b, a, glow]] {
            let mut layers = prepared.bolt_layers();
            let mut sequence = 0;
            let mut batches: [_; 5] = std::array::from_fn(|i| Batch {
                target: BatchTarget::Effect(i as u32), analytic: false, at: 0, stride: 21,
                capacity: 2, count: 0, order: 0,
            });
            for i in [smoke, order[0], dust, order[1], order[2]] {
                Batch::add_quad(&mut batches, i, &mut sequence, &mut layers);
            }
            assert_eq!([smoke, glow, a, b, dust].map(|i| batches[i].order), [1, 2, 3, 4, 5]);
            assert!(batches.iter().all(|batch| batch.count == 1));
        }
    }

    #[test]
    fn one_material_accepts_the_whole_mission_pool_and_counts_excess_rows() {
        let mut batch = Batch { target: BatchTarget::Effect(0), analytic: false, at: 0, stride: 21,
            capacity: MISSION_CAPACITY, count: 0, order: 0 };
        let (mut sequence, mut dropped) = (0, 0);
        for _ in 0..MISSION_CAPACITY + 3 {
            if !batch.full(&mut dropped) {
                batch.add(&mut sequence);
            }
        }
        assert_eq!(batch.count, 4096);
        assert_eq!(dropped, 3);
        assert_eq!(sequence, 1);
    }

    #[test]
    fn swbf2_near_fade_rewrites_cpu_and_analytic_particle_shaders() {
        for key in ["effects/particle-cpu", "effects/particle-analytic"] {
            let spec = bfe_render::programs::spec(key).unwrap();
            let (vertex, _) = bfe_render::programs::sources(spec);
            let rewritten = swbf2_near_fade_vertex(&vertex).unwrap();
            assert!(rewritten.contains("float nearDepth = -mv.z - 1.0;"), "{key}");
            assert!(rewritten.contains("float nearSpan = 2.0 * size;"), "{key}");
            bfe_render::shader::rewrite_lamps(&rewritten, bfe_render::shader::Stage::Vertex, spec.kind, spec.lamps)
                .unwrap();
        }
        assert_eq!(near_eye_alpha(0.4, 3.5), 0.0);
        assert_eq!(near_eye_alpha(1.0, 3.5), 0.0);
        assert!((near_eye_alpha(4.5, 3.5) - 0.5).abs() < 1e-6);
        assert_eq!(near_eye_alpha(8.0, 3.5), 1.0);
        assert_eq!(near_eye_alpha(15.0, 3.5), 1.0);
    }

    /// What a lowered stage declares: (inputs, outputs, uniforms) as (type, name) pairs. Lines of
    /// the form `[flat] [precision] type name;` after the qualifier. No stage says `varying` or
    /// `attribute` (reserved words of GLSL ES 3.00 that no macro of ours stands in for any more).
    fn interface(glsl: &str, _vertex: bool) -> (Vec<(String, String)>, Vec<(String, String)>, Vec<(String, String)>) {
        let (mut ins, mut outs, mut uniforms) = (Vec::new(), Vec::new(), Vec::new());
        for line in glsl.lines() {
            let line = line.trim().trim_end_matches(';');
            let mut words = line.split_whitespace().filter(|w| !matches!(*w, "flat" | "smooth" | "highp" | "mediump" | "lowp"));
            let (Some(qualifier), Some(ty), Some(name), None) = (words.next(), words.next(), words.next(), words.next()) else {
                continue;
            };
            let pair = (ty.to_string(), name.to_string());
            match qualifier {
                "in" => ins.push(pair),
                "out" => outs.push(pair),
                "varying" | "attribute" => panic!("a stage says `{qualifier}`: {line}"),
                "uniform" => uniforms.push(pair),
                _ => {}
            }
        }
        (ins, outs, uniforms)
    }

    /// Lower one stage the way the shader loader does and check what a driver would refuse at
    /// once: the header, a `main`, balanced delimiters, no uniform declared twice.
    fn lower_stage(label: &str, src: &str, vertex: bool, kind: bfe_render::shader::Kind, lamps: bool) -> String {
        use bfe_render::shader::{rewrite_lamps, to_desktop_glsl, Stage};
        let stage = if vertex { Stage::Vertex } else { Stage::Fragment };
        let rewritten = rewrite_lamps(src, stage, kind, lamps).unwrap_or_else(|e| panic!("{label}: rewrite_lamps failed: {e}"));
        let glsl = to_desktop_glsl(&rewritten, false);
        assert!(glsl.starts_with("#version 330 core\n"), "{label}: missing desktop GLSL header");
        assert!(glsl.contains("void main()"), "{label}: missing main entry point");
        let (mut braces, mut parens) = (0i32, 0i32);
        for ch in glsl.chars() {
            match ch {
                '{' => braces += 1,
                '}' => braces -= 1,
                '(' => parens += 1,
                ')' => parens -= 1,
                _ => {}
            }
            assert!(braces >= 0 && parens >= 0, "{label}: unbalanced delimiter");
        }
        assert_eq!((braces, parens), (0, 0), "{label}: unclosed delimiter");
        let (_, _, uniforms) = interface(&glsl, vertex);
        for (i, (_, name)) in uniforms.iter().enumerate() {
            assert!(uniforms[..i].iter().all(|(_, n)| n != name), "{label}: uniform {name} declared twice");
        }
        glsl
    }

    /// Lower one stage to GLSL ES 3.00 as an OpenGL ES 3.0 context compiles it.
    fn lower_es_stage(label: &str, src: &str, vertex: bool, kind: bfe_render::shader::Kind, lamps: bool) -> String {
        use bfe_render::shader::{rewrite_lamps, Stage};
        let stage = if vertex { Stage::Vertex } else { Stage::Fragment };
        let glsl = rewrite_lamps(src, stage, kind, lamps).unwrap_or_else(|e| panic!("{label}: rewrite_lamps failed: {e}"));
        assert!(glsl.starts_with("#version 300 es\n"), "{label}: missing GLSL ES 3.00 header");
        assert!(glsl.contains("void main()"), "{label}: missing main entry point");
        let (mut braces, mut parens) = (0i32, 0i32);
        for ch in glsl.chars() {
            match ch {
                '{' => braces += 1,
                '}' => braces -= 1,
                '(' => parens += 1,
                ')' => parens -= 1,
                _ => {}
            }
            assert!(braces >= 0 && parens >= 0, "{label}: unbalanced delimiter");
        }
        assert_eq!((braces, parens), (0, 0), "{label}: unclosed delimiter");
        let (_, _, uniforms) = interface(&glsl, vertex);
        for (i, (_, name)) in uniforms.iter().enumerate() {
            assert!(uniforms[..i].iter().all(|(_, n)| n != name), "{label}: uniform {name} declared twice");
        }
        glsl
    }

    fn brace_body<'a>(label: &str, src: &'a str, marker: &str) -> &'a str {
        let start = src.find(marker).unwrap_or_else(|| panic!("{label}: missing `{marker}`")) + marker.len();
        let mut depth = 1i32;
        for (offset, ch) in src[start..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &src[start..start + offset];
                    }
                }
                _ => {}
            }
        }
        panic!("{label}: unclosed `{marker}`");
    }

    /// Every vertex shader output and `gl_Position` must be assigned unconditionally before any
    /// branch in `main`, with no early `return;` and with every output rewritten on the culled
    /// path when `bfeCulled` is present.
    fn assert_vertex_outputs_defined(label: &str, vertex: &str) {
        let (_, vertex_outs, _) = interface(vertex, true);
        assert!(!vertex_outs.is_empty(), "{label}: vertex shader declares no outputs");
        let main = brace_body(label, vertex, "void main() {");
        assert!(!main.contains("return;"), "{label}: early return in vertex main risks undefined varyings");
        let prologue = main.split("if (").next().unwrap_or(main);
        let prologue = prologue.split("for (").next().unwrap_or(prologue);
        for (_, name) in &vertex_outs {
            assert!(
                prologue.contains(&format!("{name} =")),
                "{label}: varying `{name}` is not initialized before first branch"
            );
        }
        assert!(
            prologue.contains("gl_Position ="),
            "{label}: `gl_Position` is not initialized before first branch"
        );
        if main.contains("if (bfeCulled) {") {
            let culled = brace_body(label, main, "if (bfeCulled) {");
            for (_, name) in &vertex_outs {
                assert!(
                    culled.contains(&format!("{name} =")),
                    "{label}: varying `{name}` is not assigned on the `bfeCulled` path"
                );
            }
            assert!(
                culled.contains("gl_Position ="),
                "{label}: `gl_Position` is not assigned on the `bfeCulled` path"
            );
        }
    }

    /// A shader program links only when every input of the fragment stage is an output of the vertex
    /// stage with the same type and a uniform both stages name has one type.
    fn assert_stages_link(label: &str, vertex: &str, fragment: &str) {
        let (_, vertex_outs, vertex_uniforms) = interface(vertex, true);
        let (fragment_ins, _, fragment_uniforms) = interface(fragment, false);
        assert!(!fragment_ins.is_empty(), "{label}: the fragment stage reads nothing from the vertex stage");
        for (ty, name) in &fragment_ins {
            assert!(vertex_outs.contains(&(ty.clone(), name.clone())), "{label}: fragment input {ty} {name} has no matching vertex output");
        }
        for (ty, name) in &fragment_uniforms {
            if let Some((other, _)) = vertex_uniforms.iter().find(|(_, n)| n == name) {
                assert_eq!(other, ty, "{label}: uniform {name} has two types");
            }
        }
    }

    #[test]
    fn pixel_tested_shader_sources_lower_and_link_without_gl() {
        use bfe_render::shader::Kind;
        let cpu_spec = bfe_render::programs::spec("effects/particle-cpu").unwrap();
        let (cpu_vs, _) = bfe_render::programs::sources(cpu_spec);
        let refract_vs = refraction::refraction_vertex(&cpu_vs).unwrap();
        let refract_vs_glsl = lower_stage("refraction/vs", &refract_vs, true, Kind::Effect, false);
        // The refraction fragment stage is a source of its own, without the catalog's prefix.
        let refract_fs_glsl = lower_stage("refraction/fs", include_str!("particles/refraction.frag"), false, Kind::Effect, false);
        assert_stages_link("refraction", &refract_vs_glsl, &refract_fs_glsl);
        assert!(refract_vs_glsl.contains("uniform vec2 blurSettings;"));
        assert!(refract_vs_glsl.contains("refractShift = offset * (2.0 * blurSettings.x);"));
        assert!(refract_fs_glsl.contains("uniform sampler2D sceneColor;"));

        // The heat haze: its particles' stages, then the composite quad's.
        let haze_vs = haze::haze_vertex(&cpu_vs).unwrap();
        let haze_vs_glsl = lower_stage("haze/vs", &haze_vs, true, Kind::Effect, false);
        let haze_fs_glsl = lower_stage("haze/fs", include_str!("particles/haze.frag"), false, Kind::Effect, false);
        assert_stages_link("haze", &haze_vs_glsl, &haze_fs_glsl);
        assert!(haze_fs_glsl.contains("uniform sampler2D sceneDepth;"));
        let composite_vs_glsl = lower_stage("haze composite/vs", include_str!("particles/haze_composite.vert"), true, Kind::Effect, false);
        let composite_fs_glsl = lower_stage("haze composite/fs", include_str!("particles/haze_composite.frag"), false, Kind::Effect, false);
        assert_stages_link("haze composite", &composite_vs_glsl, &composite_fs_glsl);
        assert!(composite_fs_glsl.contains("uniform sampler2D hazeField;"));

        for key in ["effects/particle-cpu", "effects/particle-analytic"] {
            let spec = bfe_render::programs::spec(key).unwrap();
            let (vs_src, fs_src) = bfe_render::programs::sources(spec);
            let near_vs = swbf2_near_fade_vertex(&vs_src).unwrap();
            let vs = lower_stage(&format!("{key}/vs"), &near_vs, true, spec.kind, spec.lamps);
            let fs = lower_stage(&format!("{key}/fs"), &fs_src, false, spec.kind, spec.lamps);
            assert_stages_link(key, &vs, &fs);
            assert!(vs.contains("float nearDepth = -mv.z - 1.0;"), "{key}");
            assert!(vs.contains("float nearSpan = 2.0 * size;"), "{key}");
        }
    }

    #[test]
    fn stock_and_swbf2_particle_shaders_define_all_varyings_without_early_returns() {
        for key in [
            "effects/particle-cpu",
            "effects/particle-cpu-shadow",
            "effects/particle-analytic",
            "effects/particle-analytic-shadow",
            "effects/particle-bolt",
            "effects/particle-bolt-shadow",
        ] {
            let spec = bfe_render::programs::spec(key).unwrap();
            let (vs_src, fs_src) = bfe_render::programs::sources(spec);
            let es_vs = lower_es_stage(&format!("{key}/es/vs"), &vs_src, true, spec.kind, spec.lamps);
            let es_fs = lower_es_stage(&format!("{key}/es/fs"), &fs_src, false, spec.kind, spec.lamps);
            assert_stages_link(&format!("{key}/es"), &es_vs, &es_fs);
            assert_vertex_outputs_defined(&format!("{key}/es"), &es_vs);

            let gl_vs = lower_stage(&format!("{key}/gl/vs"), &vs_src, true, spec.kind, spec.lamps);
            let gl_fs = lower_stage(&format!("{key}/gl/fs"), &fs_src, false, spec.kind, spec.lamps);
            assert_stages_link(&format!("{key}/gl"), &gl_vs, &gl_fs);
            assert_vertex_outputs_defined(&format!("{key}/gl"), &gl_vs);
        }

        let built = built_program_sources().unwrap();
        assert_eq!(built.len(), 5);
        for program in &built {
            let es_vs = lower_es_stage(&format!("{}/es/vs", program.name), &program.vertex, true, program.kind, program.lamps);
            let es_fs = lower_es_stage(&format!("{}/es/fs", program.name), &program.fragment, false, program.kind, program.lamps);
            assert_stages_link(&format!("{}/es", program.name), &es_vs, &es_fs);
            assert_vertex_outputs_defined(&format!("{}/es", program.name), &es_vs);

            let gl_vs = lower_stage(&format!("{}/gl/vs", program.name), &program.vertex, true, program.kind, program.lamps);
            let gl_fs = lower_stage(&format!("{}/gl/fs", program.name), &program.fragment, false, program.kind, program.lamps);
            assert_stages_link(&format!("{}/gl", program.name), &gl_vs, &gl_fs);
            assert_vertex_outputs_defined(&format!("{}/gl", program.name), &gl_vs);
        }
    }
}
