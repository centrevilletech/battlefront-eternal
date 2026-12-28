//! JetpackEffects, JetpackVolume and JetpackWake (src/jetpack-effects.js,
//! jetpack-volume.js) for the soldiers drawn here, over the
//! shared Jetpack owner: the attached flame at each nozzle, bent by how the
//! pack moves, and the combustion wisps, smoke and embers it leaves behind.
//! The jetpackEffects setting picks this Enhanced look or the class's stock
//! JetExhaust effect (updateJetFlame), which the combat owner plays.
//! The nozzles sit where the class's effect authors them on the ribcage,
//! not on the pack model's own outlets (JetpackNozzles). The shared light
//! pool receives one request at the mean exhaust point while firing.
use crate::render_bridge::Bridge;
use bfe_content_native::{loader::authored_json, BattleContent};
use bfe_presentation::{
    unit_effects::jetpack::{Definition, Jetpack},
    visual_effects_layout::{jet_frame as j, jet_nozzle as n, visual_limits as lim, volume_frame as v, volume_nozzle as z, wake_frame as w, wake_particle as p},
};
use bfe_render::effects as render;

/// Soldiers jetting, or still trailing smoke, at once.
const PACKS: usize = 8;
// JetpackWake's pools: where each starts among the owner's particles, how
// many it holds, its drag and its render order (smoke under the particles).
const POOLS: [(usize, usize, f32, f64); 3] =
    [(0, lim::WAKE_COMBUSTION, 7., 11.), (lim::WAKE_COMBUSTION, lim::WAKE_SMOKE, 3., 8.), (lim::WAKE_COMBUSTION + lim::WAKE_SMOKE, lim::WAKE_EMBERS, 1.8, 11.)];
// One pack's floats: the flame's nozzles and three values, then each pool's
// four planes and three values.
const FLAME: usize = lim::NOZZLES * 11 + 3;
const PACK: usize = FLAME + (lim::WAKE_COMBUSTION + lim::WAKE_SMOKE + lim::WAKE_EMBERS) * 14 + 9;
pub const FLOATS: usize = PACKS * PACK;

// What a class's JetEffect gives: its emitters for the Enhanced nozzles, as
// authored, and its effect group for the Classic exhaust.
struct Class {
    definitions: String,
    exhaust: bool,
    classic: Option<usize>,
    // The attached effect animates the wings in place of the folded accessory.
    wings: bool,
    // An enabled mod changed the class's jet: the Enhanced nozzles step aside for it.
    own: bool,
}
impl Class {
    fn new(source: Option<&bfe_content::Value>, classic: Option<usize>) -> Self {
        let Some(source) = source else {
            return Self { definitions: "[]".into(), exhaust: false, classic, wings: false, own: false };
        };
        let definitions = authored_json(source);
        // The volume owner has fallback outlets. Only illuminate an authored exhaust.
        let exhaust = definitions.as_array().is_some_and(|rows| rows.iter().any(|row| {
            row["name"].as_str().is_some_and(|n| {
                ["JetExhaust", "JetExhaust_Left", "JetExhaust_Right"].iter().any(|name| n.eq_ignore_ascii_case(name))
            }) && row["spawner"]["offset"].as_array().is_some_and(|p| p.len() == 3)
        }));
        let definitions = definitions.to_string();
        let exhaust = exhaust && serde_json::from_str::<Vec<Definition>>(&definitions).is_ok();
        Self { definitions, exhaust, classic, wings: false, own: false }
    }

    fn light(&self, owner: &Jetpack, lights: &mut super::lights::SceneLights) {
        if self.exhaust && !self.own && owner.volume.input[v::SHOWN] != 0. && owner.volume.input[v::COUNT] > 0. {
            // JetpackEffects' EXHAUST_LIGHT, with the owner's position and throttle scale.
            let position = std::array::from_fn(|axis| owner.input[j::LIGHT_POSITION + axis]);
            super::lightning::effect_light(lights, position, [1., 0.52, 0.18], 1.5, owner.input[j::LIGHT_STRENGTH], false);
        }
    }
}
struct Pack {
    owner: Jetpack,
    unit: Option<(u32, u32)>,
    class: usize,
    seen: bool,
}
pub struct Jetpacks {
    pub enhanced: bool,
    classes: Vec<Option<Class>>,
    packs: Vec<Pack>,
    flame: u32,
    wakes: [u32; 3],
    data: usize,
    // `Math.random()` for the wake's births; it decides nothing shared.
    rng: jsrt::rng::ClassicRandom,
    /// Flame and wake draws handed to the renderer so far.
    pub draws: u64,
}
fn swbf2_jet_effect(record: &bfe_content::Value) -> Option<&str> {
    swbf2_property(record, "JetEffect")
}

fn swbf2_property<'a>(record: &'a bfe_content::Value, key: &str) -> Option<&'a str> {
    record
        .get(key)
        .and_then(bfe_content::Value::as_str)
        .or_else(|| {
            record
                .get("properties")
                .and_then(bfe_content::Value::as_array)?
                .iter()
                .rev()
                .filter_map(bfe_content::Value::as_array)
                .find_map(|pair| {
                    (pair.first()?.as_str()?.eq_ignore_ascii_case(key))
                        .then(|| pair.get(1)?.as_str())
                        .flatten()
                })
        })
        .filter(|name| !name.is_empty())
}

fn swbf2_effect_definition<'a>(
    root: &'a bfe_content::Value,
    name: &str,
) -> Option<&'a bfe_content::Value> {
    let effects = root.get("effects")?.as_object()?;
    effects.get(name).or_else(|| {
        effects
            .entries()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    })
}

fn resolve_swbf1_class(
    record: &bfe_content::Value,
    side_fx: Option<&bfe_content::Value>,
    shared_fx: &bfe_content::Value,
    effects: &[(String, usize)],
) -> Option<Class> {
    let name = record.get("JetEffect").and_then(bfe_content::Value::as_str)?;
    // jetEffect: the side's own effect of that name, else
    // the shared one, else none.
    let own = side_fx.and_then(|fx| fx.get("effects")).and_then(|e| e.get(name));
    let source = own.or_else(|| shared_fx.get("effects").and_then(|e| e.get(name)));
    let classic = effects.iter().find(|(known, _)| known == name).map(|(_, group)| *group);
    Some(Class::new(source, classic))
}

fn resolve_swbf2_class(
    record: &bfe_content::Value,
    side_fx: Option<&bfe_content::Value>,
    shared_fx: &bfe_content::Value,
    effects: &[(String, usize)],
) -> Option<Class> {
    let name = swbf2_jet_effect(record)?;
    let own = side_fx.and_then(|fx| swbf2_effect_definition(fx, name));
    let source = own.or_else(|| swbf2_effect_definition(shared_fx, name));
    let classic = effects
        .iter()
        .find(|(known, _)| known == name)
        .or_else(|| effects.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)))
        .map(|(_, group)| *group);
    // The wing models are timed emitters in JetEffect. Passing them to the
    // Enhanced pack would replace the whole sequence with two fallback jets.
    let mut class = Class::new(source, classic);
    class.wings = swbf2_property(record, "AnimatedAddon").is_some_and(|kind| kind.eq_ignore_ascii_case("wings"));
    Some(class)
}

fn resolve_class(
    family: bfe_content::GameFamily,
    record: &bfe_content::Value,
    side_fx: Option<&bfe_content::Value>,
    shared_fx: &bfe_content::Value,
    effects: &[(String, usize)],
) -> Option<Class> {
    if family == bfe_content::GameFamily::Swbf2 {
        resolve_swbf2_class(record, side_fx, shared_fx, effects)
    } else {
        resolve_swbf1_class(record, side_fx, shared_fx, effects)
    }
}

impl Jetpacks {
    /// `effects`: the battle effect library's groups by name. `data`: where
    /// this owner's floats start in the effect data.
    pub fn new(content: &BattleContent, bridge: &mut Bridge, resources: &mut crate::resources::Resources, effects: &[(String, usize)], data: usize) -> Result<Self, String> {
        let shadow_cascades = bridge.shadow_cascades();
        let defs = content.defs()?;
        let battle = &content.content.battle;
        let family = battle.family;
        let mut classes = Vec::new();
        classes.resize_with(defs.registry.classes.len() + 1, || None);
        for class in &defs.classes {
            let Some(id) = class.registry_id else {
                continue;
            };
            let side = defs.names.text(class.side);
            let side_fx = battle.sides.iter().find(|s| s.name == side).and_then(|s| s.fx.as_ref());
            if let Some(mut entry) = resolve_class(family, &class.record, side_fx, content.visual_effects(), effects) {
                let changes = &content.mod_changes;
                entry.own = changes.class_look("entc", defs.names.text(class.name), &["base", "JetEffect"])
                    || swbf2_jet_effect(&class.record).is_some_and(|effect| changes.effect(effect));
                if entry.own {
                    super::mod_look("jetpack", defs.names.text(class.name));
                }
                classes[id as usize] = Some(entry);
            }
        }
        let shadows = shadow_cascades > 0;
        // JetpackVolume's density field: 32 cubed bytes, repeating, linear.
        let source = resources.source(
            &serde_json::json!({"width":32,"height":32,"depth":32,"target":glow::TEXTURE_3D,"format":1028,"dataType":1009,"srgb":false}).to_string(),
        )?;
        resources.source_pixels(source, &bfe_render::effect_resources::flame_noise())?;
        let sample = resources.sample(
            source,
            r#"{"wrapS":1000,"wrapT":1000,"wrapR":1000,"min":1006,"mag":1006,"anisotropy":1,"flip":false,"premultiply":false,"alignment":1,"mipmaps":false,"compare":null}"#,
        )?;
        resources.upload(sample)?;
        let noise = bridge.r.core.add_texture(resources.texture(sample)?);
        let flame = bridge.effect_batch(bfe_render::effect_layout::FLAME as u32, 0, shadows, -1, lim::NOZZLES as u32, -1, &[noise as i32])?;
        let mut wakes = [0; 3];
        for (kind, (_, capacity, _, _)) in POOLS.iter().enumerate() {
            wakes[kind] = bridge.effect_batch(bfe_render::effect_layout::WAKE as u32, kind as u32, shadows, -1, *capacity as u32, -1, &[])?;
        }
        bridge.fx_reserve((data + FLOATS) as u32);
        Ok(Self {
            enhanced: true,
            classes,
            packs: (0..PACKS).map(|_| Pack { owner: Jetpack::default(), unit: None, class: usize::MAX, seen: false }).collect(),
            flame,
            wakes,
            data,
            rng: jsrt::rng::ClassicRandom::new(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0., |t| t.subsec_nanos() as f64)),
            draws: 0,
        })
    }
    /// Batch handles for the attached flame and the combustion, smoke and ember pools.
    pub(crate) fn published(&self) -> (u32, [u32; 3]) {
        (self.flame, self.wakes)
    }
    /// The Classic exhaust's effect group for a class with a JetEffect.
    pub fn classic(&self, class: usize) -> Option<usize> {
        self.classes.get(class)?.as_ref()?.classic
    }
    /// Hide the folded accessory only if there is a flight effect to replace it.
    pub(crate) fn shows_wings(&self, class: usize) -> bool {
        self.classes.get(class).and_then(Option::as_ref).is_some_and(|known| known.wings && known.classic.is_some())
    }
    /// Wings and modded effects keep their authored group in either mode.
    pub fn enhanced_for(&self, class: usize) -> bool {
        self.enhanced && !self.classes.get(class).and_then(Option::as_ref).is_some_and(|known| known.own || known.wings)
    }
    /// Whether this unit currently holds an active or decaying jetpack slot.
    pub fn tracks(&self, unit: (u32, u32)) -> bool {
        self.packs.iter().any(|pack| pack.unit == Some(unit))
    }
    pub fn begin(&mut self) {
        for pack in &mut self.packs {
            pack.seen = false;
        }
    }
    /// updateJetFlame for one body: `active` while he is jetting
    /// and alive; `position` and `quaternion` are his ribcage's as posed
    /// this frame. A body takes a pack when it lights, and keeps it while
    /// its throttle runs down and its wake lives.
    #[allow(clippy::too_many_arguments)]
    pub fn update(&mut self, unit: (u32, u32), class: usize, active: bool, position: [f64; 3], quaternion: [f64; 4], velocity: [f64; 3], dt: f64) {
        let Some(known) = self.classes.get(class).and_then(Option::as_ref) else {
            return;
        };
        let held = self.packs.iter().position(|pack| pack.unit == Some(unit));
        let at = match held {
            Some(at) => at,
            None if active && self.enhanced_for(class) => {
                let Some(at) = self.packs.iter().position(|pack| pack.unit.is_none()) else {
                    return;
                };
                // A pack last worn by another class is rebuilt for this
                // one's nozzles; lighting a pack is not a per-frame path.
                if self.packs[at].class != class {
                    self.packs[at].owner = Jetpack::new(serde_json::from_str::<Vec<Definition>>(&known.definitions).unwrap_or_default());
                    self.packs[at].class = class;
                }
                self.packs[at].unit = Some(unit);
                at
            }
            None => return,
        };
        let pack = &mut self.packs[at];
        pack.seen = true;
        let x = &mut pack.owner.input;
        x[j::DT] = dt;
        x[j::ACTIVE] = active as u8 as f64;
        x[j::ENHANCED] = self.enhanced as u8 as f64;
        x[j::POSITION..j::POSITION + 3].copy_from_slice(&position);
        x[j::QUATERNION..j::QUATERNION + 4].copy_from_slice(&quaternion);
        x[j::VELOCITY..j::VELOCITY + 3].copy_from_slice(&velocity);
        // No outlet frames from the model: the owner places each nozzle
        // from its authored offset on the ribcage.
        for nozzle in 0..lim::NOZZLES {
            pack.owner.nozzles[nozzle * n::STRIDE + n::HAS_PREVIOUS] = 0.;
            pack.owner.nozzles[nozzle * n::STRIDE + n::RADIUS] = 0.034;
        }
        let rng = &mut self.rng;
        pack.owner.frame(&mut || rng.uniform());
    }
    /// The frame's draws: each pack's flame, then its wake pools. A pack
    /// whose body is gone, or that has burnt out, goes back to the pool.
    pub fn finish(&mut self, depth: bool, lights: &mut super::lights::SceneLights, bridge: &mut Bridge) {
        let mut draws = bridge.r.effects.input[render::IN_DRAWS] as usize;
        for at in 0..self.packs.len() {
            let pack = &mut self.packs[at];
            if pack.unit.is_none() {
                continue;
            }
            let wake = &pack.owner.wake;
            let live = (0..3).any(|kind| wake.input[w::COUNTS + kind] > 0.) || pack.owner.input[j::THROTTLE] > 0.;
            if !pack.seen || !live {
                pack.owner.input[j::CLEAR] = 1.;
                let rng = &mut self.rng;
                pack.owner.frame(&mut || rng.uniform());
                pack.unit = None;
                continue;
            }
            let base = self.data + at * PACK;
            // JetpackVolume.publish: the nozzles as the owner bent them.
            if let Some(Some(class)) = self.classes.get(pack.class) {
                class.light(&pack.owner, lights);
            }
            let volume = &pack.owner.volume;
            let count = (volume.input[v::COUNT] as usize).min(lim::NOZZLES);
            if volume.input[v::SHOWN] != 0. && count > 0 && draws < render::MAX_DRAWS {
                let x = &mut bridge.r.effects.data[base..base + FLAME];
                for i in 0..count {
                    let row = &volume.arrays[i * z::STRIDE..][..z::STRIDE];
                    x[i * 3..i * 3 + 3].copy_from_slice(&row[z::POSITION..z::POSITION + 3]);
                    x[count * 3 + i * 3..count * 3 + i * 3 + 3].copy_from_slice(&row[z::DIRECTION..z::DIRECTION + 3]);
                    x[count * 6 + i * 3..count * 6 + i * 3 + 3].copy_from_slice(&row[z::BEND..z::BEND + 3]);
                    x[count * 9 + i] = row[z::RADIUS];
                    x[count * 10 + i] = row[z::PHASE];
                }
                x[count * 11..count * 11 + 3].copy_from_slice(&[volume.input[v::TIME] as f32, volume.input[v::POWER] as f32, depth as u8 as f32]);
                let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
                row.fill(0.);
                row[..6].copy_from_slice(&[render::KIND_BATCH as f64, self.flame as f64, count as f64, 0., base as f64, count as f64]);
                row[render::DRAW_KEY + 1] = 10.;
                row[render::DRAW_KEY + 5] = self.flame as f64;
                draws += 1;
                self.draws += 1;
            }
            // WakePool.publish: birth, flow, axis and style for each particle.
            let mut pool_at = base + FLAME;
            for (kind, (first, capacity, drag, order)) in POOLS.iter().enumerate() {
                let count = (wake.input[w::COUNTS + kind] as usize).min(*capacity);
                if count > 0 && draws < render::MAX_DRAWS {
                    let x = &mut bridge.r.effects.data[pool_at..pool_at + capacity * 14 + 3];
                    for i in 0..count {
                        let row = &wake.particles[(first + i) * p::STRIDE..][..p::STRIDE];
                        x[i * 4..i * 4 + 4].copy_from_slice(&row[p::POSITION..p::POSITION + 4]);
                        x[count * 4 + i * 4..count * 4 + i * 4 + 4].copy_from_slice(&row[p::VELOCITY..p::VELOCITY + 4]);
                        x[count * 8 + i * 4..count * 8 + i * 4 + 4].copy_from_slice(&row[p::DIRECTION..p::DIRECTION + 4]);
                        x[count * 12 + i * 2] = row[p::SEED];
                        x[count * 12 + i * 2 + 1] = row[p::OPACITY];
                    }
                    x[count * 14..count * 14 + 3].copy_from_slice(&[wake.input[w::TIME] as f32, kind as f32, *drag]);
                    let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
                    row.fill(0.);
                    row[..6].copy_from_slice(&[render::KIND_BATCH as f64, self.wakes[kind] as f64, count as f64, 0., pool_at as f64, count as f64]);
                    row[render::DRAW_KEY + 1] = *order;
                    row[render::DRAW_KEY + 5] = self.wakes[kind] as f64;
                    draws += 1;
                    self.draws += 1;
                }
                pool_at += capacity * 14 + 3;
            }
        }
        bridge.r.effects.input[render::IN_DRAWS] = draws as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_class(class: Class, enhanced: bool) -> Jetpacks {
        Jetpacks {
            enhanced,
            classes: vec![Some(class)],
            packs: vec![Pack { owner: Jetpack::default(), unit: None, class: usize::MAX, seen: false }],
            flame: 0,
            wakes: [0; 3],
            data: 0,
            rng: jsrt::rng::ClassicRandom::new(1.),
            draws: 0,
        }
    }

    #[test]
    fn wing_flight_plays_the_authored_group_without_claiming_a_flame_slot() {
        let parse = |s| bfe_content::json::parse(s).unwrap();
        let flyer = parse(r#"{"properties":[["JetEffect","flap"],["AnimatedAddon","WINGS"]]}"#);
        let pack = parse(r#"{"effects":{"flap":[{"name":"wings","geometry":{"type":"geometry","model":"tip"}}]}}"#);
        let effects = [("flap".to_string(), 3)];
        for enhanced in [false, true] {
            let class = resolve_swbf2_class(&flyer, None, &pack, &effects).unwrap();
            let mut jets = with_class(class, enhanced);
            jets.update((1, 2), 0, true, [0.; 3], [0., 0., 0., 1.], [0.; 3], 0.04);
            assert!(!jets.tracks((1, 2)), "enhanced={enhanced}");
            assert!(!jets.enhanced_for(0));
            assert!(jets.shows_wings(0));
            assert_eq!(jets.classic(0), Some(3));
        }
        let missing = resolve_swbf2_class(&flyer, None, &bfe_content::Value::Null, &[]).unwrap();
        let jets = with_class(missing, true);
        assert!(!jets.shows_wings(0) && !jets.enhanced_for(0));
    }

    #[test]
    #[ignore = "requires prepared Battlefront II Geonosis Hunt (BFE_SWBF2_PREPARED)"]
    fn geonosian_hunt_wings_cycle_through_the_mission_models_on_the_moving_body() {
        use bfe_presentation::{layout::{self, draw as d, draw_kind, frame as f, header as h}, Limits, Presentation};
        let root = std::env::var_os("BFE_SWBF2_PREPARED").expect("set BFE_SWBF2_PREPARED");
        let read = |path: &str| {
            let bytes = std::fs::read(std::path::Path::new(&root).join(path)).unwrap();
            bfe_content::json::parse_bytes(&bytes).unwrap()
        };
        let side = read("sides/geo/units.json");
        let record = side.get("units").unwrap().get("geo_inf_geonosian").unwrap();
        let pack = read("maps/geo1/effects/geo1c_hunt/effects.json");
        let library = bfe_content_native::effects::Effects::compile(pack.get("effects").unwrap()).unwrap();
        let mut content: bfe_presentation::Content = serde_json::from_value(library.descriptor).unwrap();
        content.swbf2_particle_axes = true;
        let limits = Limits { effects: 4, emitters: 16, particles: 16, commands: 4, events: 64 };
        for enhanced in [false, true] {
            let class = resolve_swbf2_class(record, None, &pack, &library.handles).unwrap();
            let jets = with_class(class, enhanced);
            assert!(!jets.enhanced_for(0));
            let group = jets.classic(0).unwrap();
            let mut fx = super::super::effects::Spawner::new(Presentation::new(content.clone(), limits));
            let handle = fx.start_turned(group, [0.; 3], [0.; 3], [0., 0., 0., 1.], 1).unwrap();
            let mut frames = Vec::new();
            for tick in 1..=24 {
                let chest = [f64::from(tick), 1., 2.];
                fx.owner.input[f::VERSION] = layout::VERSION as f64;
                fx.owner.input[f::DT] = 1. / 60.;
                fx.owner.input[f::PRESENT] = 1.;
                fx.sync(handle, chest, None, None);
                fx.frame();
                assert!(fx.playing(handle), "wings stopped at tick {tick}");
                fx.owner.input[f::COMMANDS] = 0.;
                for row in fx.owner.draws.chunks_exact(d::STRIDE).take(fx.owner.header[h::DRAWS] as usize) {
                    assert_eq!(row[d::KIND], f64::from(draw_kind::MODEL));
                    assert_eq!(&row[d::POSITION..d::POSITION + 3], &chest);
                    frames.push(row[d::DEFINITION] as usize);
                }
            }
            frames.dedup();
            let cycle = &content.groups[group];
            assert!(cycle.len() > 1 && frames.starts_with(&cycle.repeat(2)), "enhanced={enhanced} frames={frames:?}");
        }
    }

    #[test]
    fn resolves_swbf2_jet_effect_from_property_list_and_builds_nozzles() {
        let parse = |s| bfe_content::json::parse(s).unwrap();
        let top = parse(r#"{"JetEffect":"alpha_jet"}"#);
        assert_eq!(swbf2_jet_effect(&top), Some("alpha_jet"));

        let props = parse(r#"{"properties":[["JetEffect","first_jet"],["jeteffect","second_jet"]]}"#);
        assert_eq!(swbf2_jet_effect(&props), Some("second_jet"));

        let empty = parse(r#"{"properties":[["JetEffect",""]]}"#);
        assert_eq!(swbf2_jet_effect(&empty), None);

        let pack = parse(
            r#"{"effects":{"Second_Jet":[{"name":"JetExhaust","spawner":{"offset":[[-0.3,-0.3],[-0.2,-0.2],[0.12,0.12]],"box":[[-1,-1],[0,0],[0,0]]}},{"name":"JetExhaust","spawner":{"offset":[[-0.3,-0.3],[-0.2,-0.2],[-0.12,-0.12]],"box":[[-1,-1],[0,0],[0,0]]}}]}}"#,
        );
        let shared = parse(r#"{"effects":{}}"#);
        let effects = vec![("Second_Jet".to_string(), 7)];
        let resolved = resolve_class(
            bfe_content::GameFamily::Swbf2,
            &props,
            Some(&pack),
            &shared,
            &effects,
        )
        .unwrap();
        assert_eq!(resolved.classic, Some(7));
        let parsed: Vec<Definition> = serde_json::from_str(&resolved.definitions).unwrap();
        let mut owner = Jetpack::new(parsed);
        assert_eq!(owner.input[j::NOZZLES], 2.);
        let mut lights = crate::online::lights::SceneLights::new();
        owner.input[j::DT] = 0.04;
        owner.input[j::ACTIVE] = 1.;
        owner.input[j::ENHANCED] = 1.;
        owner.input[j::QUATERNION + 3] = 1.;
        owner.frame(&mut || 0.5);
        resolved.light(&owner, &mut lights);
        lights.frame(0.04, [0.; 3], 50.);
        assert_eq!(lights.count, 1);
        assert_eq!(&lights.packed[..4], &[-0.42, -0.2, 0., 1.5]);
        let strength = owner.input[j::LIGHT_STRENGTH];
        assert_eq!(&lights.packed[4..7], &[strength, 0.52 * strength, 0.18 * strength]);
        Class::new(None, None).light(&owner, &mut lights);
        let malformed = parse(r#"[{"name":"JetExhaust","spawner":{"offset":[1,2,3]}}]"#);
        Class::new(Some(&malformed), None).light(&owner, &mut lights);
        let mut modded = resolve_class(bfe_content::GameFamily::Swbf2, &props, Some(&pack), &shared, &effects).unwrap();
        modded.own = true;
        modded.light(&owner, &mut lights);
        owner.input[j::ACTIVE] = 0.;
        owner.frame(&mut || 0.5);
        resolved.light(&owner, &mut lights);
        lights.frame(0.04, [0.; 3], 50.);
        assert_eq!(lights.count, 0);
        let mut jets = with_class(resolved, true);
        jets.update((1, 2), 0, true, [0.; 3], [0., 0., 0., 1.], [0.; 3], 0.04);
        assert!(jets.enhanced_for(0) && jets.tracks((1, 2)));
        assert!(!jets.shows_wings(0));
        assert_eq!(jets.packs[0].owner.input[j::NOZZLES], 2.);
    }

    #[test]
    fn swbf1_jet_effect_lookup_stays_exact_and_keeps_empty_names() {
        let parse = |s| bfe_content::json::parse(s).unwrap();
        let record = parse(r#"{"JetEffect":"AlphaPack"}"#);
        let side_fx = parse(
            r#"{"effects":{"alphapack":[{"name":"JetExhaust","spawner":{"offset":[[-0.3,-0.3],[-0.2,-0.2],[0.0,0.0]],"box":[[-1,-1],[0,0],[0,0]]}}]}}"#,
        );
        let shared_fx = parse(
            r#"{"effects":{"AlphaPack":[{"name":"JetExhaust","spawner":{"offset":[[-0.3,-0.3],[-0.2,-0.2],[0.14,0.14]],"box":[[-1,-1],[0,0],[0,0]]}},{"name":"JetExhaust","spawner":{"offset":[[-0.3,-0.3],[-0.2,-0.2],[-0.14,-0.14]],"box":[[-1,-1],[0,0],[0,0]]}}]}}"#,
        );
        let effects = vec![("alphapack".to_string(), 1), ("AlphaPack".to_string(), 2)];

        // Swbf1 must ignore the case-variant side definition and classic entry,
        // falling through to the exact shared definition and exact classic match.
        let swbf1 = resolve_class(
            bfe_content::GameFamily::Swbf1,
            &record,
            Some(&side_fx),
            &shared_fx,
            &effects,
        )
        .unwrap();
        assert_eq!(swbf1.classic, Some(2));
        let nozzles: Vec<Definition> = serde_json::from_str(&swbf1.definitions).unwrap();
        assert_eq!(Jetpack::new(nozzles).input[j::NOZZLES], 2.);

        // Swbf1 retains a class entry with empty definitions for an empty JetEffect,
        // and never reads a Swbf2 properties list.
        let empty = parse(r#"{"JetEffect":""}"#);
        let kept = resolve_class(
            bfe_content::GameFamily::Swbf1,
            &empty,
            Some(&side_fx),
            &shared_fx,
            &effects,
        )
        .unwrap();
        assert_eq!(kept.definitions, "[]");
        assert_eq!(kept.classic, None);

        let props_only = parse(r#"{"properties":[["JetEffect","AlphaPack"]]}"#);
        assert!(resolve_class(
            bfe_content::GameFamily::Swbf1,
            &props_only,
            Some(&side_fx),
            &shared_fx,
            &effects,
        )
        .is_none());
    }
}
