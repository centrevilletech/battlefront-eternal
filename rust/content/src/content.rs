//! A battle's content decoded: the model packs and the battle's weapon
//! models (game.js's merge), the bodies and their clip banks, droideka
//! clips, the map's collision, the vehicle pack's templates and the props'
//! models, clips and bodies, the death regions, the AI's route table. Built
//! from a loaded Battle (src/battle.rs) in game.js's order.

use crate::actor::{build_actor, Actor};
use crate::battle::Battle;
use crate::bin_arrays::f32s;
use crate::clips::{
    keep_last_tracks, leave_aimed_nodes, load_clips, load_clips_by_crc, load_clips_by_key, merge_clips, Clips, CrcBindStats,
};
use crate::collision::{
    json_shape, range_shape, range_shape_local_swbf2, range_shape_transformed_swbf2,
    BodyTriangles, MapCollision,
};
use crate::models::{model_pack, model_pack_swbf2, ModelMap};
use crate::regions::{death_regions, BuiltRegion};
use crate::value::{Object, Value};
use bfe_family::GameFamily;
use std::collections::HashMap;

/// The clips a droideka walks, rolls and dies by, in both games' banks.
const DROIDEKA_CLIPS: [&str; 12] = [
    "idle", "turnl", "turnr", "death01", "idle_to_leftfoot", "walk_leftfoot_rightfoot", "walk_rightfoot_leftfoot",
    "leftfoot_to_idle", "rightfoot_to_idle", "fold", "roll", "unfold",
];
use std::rc::Rc;

/// A vehicle class's template (src/vehicles.js 1971-2000, without the
/// presentation batches): its rig record, parts, collision shape, clips
/// (walker banks' repeated joints dropped), wheels and muzzles.
pub struct VehicleTemplate {
    pub name: String,
    pub rig: Value,
    pub parts: crate::models::Model,
    pub shape: BodyTriangles,
    /// The model's clips with every joint's keys. Classes may share a model: a pose takes `clips_of` its class.
    pub clips: Option<Clips>,
    pub wheel_radii: Vec<(String, f64)>,
    pub muzzle_tips: Vec<(String, [f64; 3])>,
    /// gearFoot: how far below its origin it stands on its
    /// gear (a craft with a takeoff clip), else None.
    pub gear_foot: Option<f64>,
}

impl VehicleTemplate {
    /// The model's clips as a vehicle of `class` plays them: a walker's without the nodes that class's guns turn
    /// and slide.
    pub fn clips_of(&self, class: &Value) -> Option<Clips> {
        let mut clips = self.clips.clone()?;
        let bones: Vec<String> = crate::derived::rig_bones(&self.rig).into_iter().map(|b| b.name).collect();
        leave_aimed_nodes(&mut clips, &bones, class);
        Some(clips)
    }
}

/// A prop instance's collision bodies (`body(range)`), by look.
pub struct PropBodies {
    pub instance: usize,
    /// True for 2005 props driven by `worldAnimations` groups or hierarchies:
    /// their look shapes stay in model space so the simulation kernel admits
    /// them once as moving bodies rather than baking a fixed world-space copy.
    pub world_animated: bool,
    pub built: Option<BodyTriangles>,
    pub destroyed: Option<BodyTriangles>,
    pub unbuilt: Option<BodyTriangles>,
}

/// A placed power-up as src/placed-items.js spawns it at the battle's
/// start: its item, its place (the matrix's translation), its heading (the
/// forward axis about up, Math.atan2(e[8], e[10])) and team.
pub struct PlacedItem {
    /// Its place in props.json's `items`.
    pub index: usize,
    pub item: Value,
    pub position: crate::three::Vector3,
    pub yaw: f64,
    /// `entry.team || 0`.
    pub team: Value,
}

pub struct Content {
    pub battle: Battle,
    /// Each side's weapons.bin pack, in `sides` order.
    pub weapon_packs: Vec<(String, ModelMap)>,
    pub vehicle_models: Option<ModelMap>,
    pub vehicle_extras: Option<ModelMap>,
    pub props_models: Option<ModelMap>,
    /// weaponModels: the played side's pack, the other sides'
    /// (first name wins), then the vehicle pack's extras (a headless world
    /// has no turret extras). Values say which pack each came from.
    pub weapon_models: ModelMap,
    pub weapon_model_sources: Vec<(String, String)>,
    /// Bodies by "<side>/<model>".
    pub actors: Vec<(String, Actor)>,
    /// The shared clips each body plays (anims.json on its bones), by body.
    pub body_clips: Vec<(String, Rc<Clips>)>,
    /// Per-unit CRC-bound clip banks by `"<side>/<class>"` (2005 only; empty for 2004).
    pub unit_clips: Vec<(String, Rc<Clips>)>,
    /// Per-unit CRC animation bind diagnostics (2005 only; empty for 2004).
    pub unit_anim_stats: Vec<(String, CrcBindStats)>,
    /// Droideka classes' own clips on their bodies, by "<side>/<class>".
    pub walker_clips: Vec<(String, Clips)>,
    pub collision: MapCollision,
    pub vehicle_templates: Vec<VehicleTemplate>,
    pub vehicle_blockers: Option<BodyTriangles>,
    pub prop_bodies: Vec<PropBodies>,
    /// clipsFor: a model's clips, by model, in first-use order.
    pub prop_clips: Vec<(String, Option<Clips>)>,
    pub death_regions: Vec<(Value, BuiltRegion)>,
    /// ai-nav.bin's routing words (routeWords).
    pub route_words: Option<Result<Vec<u32>, String>>,
    /// The placed power-ups a world spawns at the start.
    pub placed_items: Vec<PlacedItem>,
}

/// The rig used to pose a 2005 craft or ground vehicle and, for flyers, to
/// find the landing gear contact plane at the start of the takeoff clip.
#[derive(Clone, Debug)]
pub struct CraftRig {
    pub class: String,
    pub model: String,
    /// The model's bones, `[{name, parent, local}]`.
    pub bones: Value,
    /// Rigid parts are bone-local. Parts with vertex joints are model-local.
    pub parts: Vec<crate::models::Part>,
    /// The class's `takeoff` clip on these bones, when its bank has one.
    pub takeoff: Option<crate::clips::Clip>,
}

impl CraftRig {
    /// The model name all of a vehicle's parts are registered under, in their
    /// order, for the hull pipeline to draw them on its own rig.
    pub fn hull_name(model: &str) -> String {
        format!("hullrig:{model}")
    }

    /// What the hull pipeline draws for the vehicle template of `model` whose
    /// pack holds `parts`, and the name its materials are registered under:
    /// those parts when there are any (a 2004 pack always has them), else the
    /// rig of that model the presentation read (a 2005 vehicle's pack has none).
    /// Keep those parts' bind skeleton with them. A map can use a different
    /// skeleton for a vehicle of the same name.
    pub fn drawn_parts<'a>(
        model: &str, parts: &'a [crate::models::Part], rigs: &'a [CraftRig],
    ) -> (String, &'a [crate::models::Part], Option<&'a Value>) {
        match rigs.iter().find(|r| r.model.eq_ignore_ascii_case(model)).filter(|_| parts.is_empty()) {
            Some(rig) => (Self::hull_name(&rig.model), &rig.parts, Some(&rig.bones)),
            None => (model.to_string(), parts, None),
        }
    }

}

/// The craft rigs of one 2005 side (`craftrigs.json` and its vertex and index
/// buffers): each flyer, hover and walker class of the side whose model has a
/// rig, with its `takeoff` clip from the side's banks bound to the rig's bones
/// by CRC (a flyer's; a ground vehicle has none).
pub fn craft_rigs(battle: &Battle, side: &str, rigs: &Value, buf: &[u8], index: &[u8]) -> Result<Vec<CraftRig>, String> {
    let Some(units) = battle.sides.iter().find(|s| s.name == side).and_then(|s| s.units.as_object()) else {
        return Ok(Vec::new());
    };
    let banks = battle
        .swbf2
        .as_ref()
        .and_then(|s| s.side_anim_banks.iter().find(|(name, _, _)| name == side))
        .map(|(_, meta, bin)| floats(bin).map(|f| (meta, f)))
        .transpose()?;
    decode_craft_rigs(units, side, rigs, buf, index, banks)
}

fn decode_craft_rigs(
    units: &Object, side: &str, rigs: &Value, buf: &[u8], index: &[u8],
    banks: Option<(&Value, Rc<[f32]>)>,
) -> Result<Vec<CraftRig>, String> {
    let mut out = Vec::new();
    let models = rigs.get("models").and_then(Value::as_object);
    let table: Vec<(Rc<str>, Value)> = models
        .into_iter()
        .flat_map(|m| m.entries())
        .map(|(name, rig)| (Rc::from(name), rig.get("parts").cloned().unwrap_or(Value::Null)))
        .collect();
    let pack = model_pack_swbf2(
        Some(&Value::Object(Rc::new(Object::from_written(table)))),
        &floats(buf)?,
        &indices(index)?,
        &format!("sides/{side}/craftrigs.json"),
    )?;
    for (class_name, def) in units.entries() {
        if !matches!(def.get("base").and_then(Value::as_str), Some("flyer" | "commandflyer" | "hover" | "walker" | "commandwalker")) {
            continue;
        }
        let Some(model) = def.get("model").and_then(Value::as_str).map(str::to_ascii_lowercase) else {
            continue;
        };
        let (Some(rig), Some(parts)) = (models.and_then(|m| m.get(&model)), pack.get(&model)) else {
            continue;
        };
        let bones = rig.get("bones").cloned().unwrap_or(Value::Null);
        let takeoff = craft_takeoff(def, &bones, banks.as_ref().map(|(meta, f)| (*meta, f)))?;
        out.push(CraftRig { class: class_name.to_string(), model, bones, parts: parts.as_ref().clone(), takeoff });
    }
    Ok(out)
}

/// Bind the takeoff clip on the supplied model bones, in the same order used by the renderer.
pub fn craft_takeoff(
    def: &Value,
    bones: &Value,
    banks: Option<(&Value, &Rc<[f32]>)>,
) -> Result<Option<crate::clips::Clip>, String> {
    let names: Vec<String> = bones
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|bone| bone.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    let bank = def
        .get("properties")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|p| p.at(0).and_then(Value::as_str).is_some_and(|k| k.eq_ignore_ascii_case("AnimationName")))
        .and_then(|p| p.at(1).and_then(Value::as_str).map(str::to_string));
    Ok(match (bank, banks) {
        (Some(bank), Some((meta, bank_floats))) => {
            let names_of = HashMap::from([(crate::zero_hash::crc_hex("takeoff"), vec!["takeoff".to_string()])]);
            load_clips_by_crc(meta, bank_floats, &[bank], &names, &names_of)?
                .0
                .list
                .into_iter()
                .find(|clip| clip.name == "takeoff")
        }
        _ => None,
    })
}

/// The surface a parked 2005 craft of `craft` (`"<side>/<class>"`) is drawn
/// with, in its model's space.
#[derive(Clone, Debug, PartialEq)]
pub struct ParkedHull {
    pub craft: String,
    pub positions: Vec<f32>,
    pub indices: Vec<u32>,
}

/// How a side's flyers stand on a deck: their contact heights and drawn hulls.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parked {
    pub floors: Vec<(String, f64)>,
    pub hulls: Vec<ParkedHull>,
}

/// Preserve the bind floor for models without a takeoff clip. Two classes
/// sharing a model can lower their gear by different amounts. `drawn`: with the
/// drawn hulls, which only a Space battle has a use for.
#[allow(clippy::too_many_arguments)]
pub(crate) fn parked_craft(
    units: &Value, side: &str, rigs: &Value, buf: &[u8], index: &[u8], meta: &Value, bank: &[u8], drawn: bool,
) -> Result<Parked, String> {
    let mut floors = craft_model_floors(rigs, buf)?;
    let mut hulls = Vec::new();
    let Some(units) = units.as_object() else { return Ok(Parked { floors, hulls }) };
    for craft in decode_craft_rigs(units, side, rigs, buf, index, Some((meta, floats(bank)?)))? {
        let flies = matches!(units.get(&craft.class).and_then(|d| d.get("base")).and_then(Value::as_str), Some("flyer" | "commandflyer"));
        if !(flies && drawn) && craft.takeoff.is_none() { continue; }
        let model = rigs.get("models").and_then(|m| m.get(&craft.model)).ok_or("missing craft rig")?;
        let sound = crate::derived::validate_rig(model);
        // A rig that cannot be posed gives no drawn hull: that craft keeps the game's own.
        if flies && drawn && sound.is_ok() {
            if let Some((positions, indices)) = crate::gear::parked_surface(model, &craft.parts, craft.takeoff.as_ref()) {
                hulls.push(ParkedHull { craft: format!("{side}/{}", craft.class), positions, indices });
            }
        }
        let Some(clip) = craft.takeoff else { continue };
        sound?;
        let batches = crate::gear::vehicle_batches(model, &craft.parts);
        if let Some(height) = crate::gear::parked_foot(model, &batches, &clip) {
            floors.push((format!("{side}/{}", craft.class), -height));
        }
    }
    Ok(Parked { floors, hulls })
}

/// The bind-pose fallback for models without a usable lift clip. Rigid
/// vertices are joint-local and skinned vertices are already in model space.
pub fn craft_model_floors(rigs: &Value, buf: &[u8]) -> Result<Vec<(String, f64)>, String> {
    let floats = f32s(buf).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let Some(models) = rigs.get("models").and_then(Value::as_object) else {
        return Ok(out);
    };
    for (name, model) in models.entries() {
        let bones: &[Value] = model.get("bones").and_then(Value::as_array).unwrap_or(&[]);
        let local = |b: &Value| -> [f64; 16] {
            let mut m = [0.0; 16];
            m[0] = 1.0; m[5] = 1.0; m[10] = 1.0; m[15] = 1.0;
            if let Some(values) = b.get("local").and_then(Value::as_array).filter(|v| v.len() == 16) {
                for (k, v) in values.iter().enumerate() {
                    m[k] = v.as_f64().unwrap_or(m[k]);
                }
            }
            m
        };
        // Each bone's bind matrix in the model's space, parents first (a parent
        // listed after its child, or missing, counts as the model's root).
        let mut world: Vec<Option<[f64; 16]>> = vec![None; bones.len()];
        for _ in 0..bones.len() {
            for i in 0..bones.len() {
                if world[i].is_some() {
                    continue;
                }
                let parent = bones[i].get("parent").and_then(Value::as_f64).filter(|p| *p >= 0.0).map(|p| p as usize);
                world[i] = match parent.filter(|&p| p < bones.len() && p != i) {
                    None => Some(local(&bones[i])),
                    Some(p) => world[p].map(|w| mul4(&w, &local(&bones[i]))),
                };
            }
        }
        let names: Vec<String> = bones
            .iter()
            .map(|b| b.get("name").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase())
            .collect();
        let mut floor = f64::INFINITY;
        for part in model.get("parts").and_then(Value::as_array).unwrap_or(&[]) {
            let bone = part.get("bone").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
            let matrix = names.iter().position(|n| *n == bone).and_then(|i| world[i]);
            let start = part.get("vertexOffset").and_then(Value::as_f64).unwrap_or(-1.0);
            let count = part.get("vertexCount").and_then(Value::as_f64).unwrap_or(0.0);
            if start < 0.0 || count <= 0.0 {
                continue;
            }
            let (start, count) = (start as usize / 4, count as usize);
            for v in 0..count {
                let Some(p) = floats.get(start + v * 8..start + v * 8 + 3) else {
                    return Err(format!("craft model '{name}': vertex {v} outside the buffer"));
                };
                let (x, y, z) = (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]));
                let height = match matrix {
                    Some(m) => m[1] * x + m[5] * y + m[9] * z + m[13],
                    None => y,
                };
                floor = floor.min(height);
            }
        }
        if floor.is_finite() {
            out.push((name.to_ascii_lowercase(), floor));
        }
    }
    Ok(out)
}

/// `a * b` for column-major 4 x 4 matrices.
fn mul4(a: &[f64; 16], b: &[f64; 16]) -> [f64; 16] {
    std::array::from_fn(|i| {
        let (row, col) = (i % 4, i / 4);
        (0..4).map(|k| a[row + 4 * k] * b[k + 4 * col]).sum()
    })
}

fn floats(bytes: &[u8]) -> Result<Rc<[f32]>, String> {
    Ok(Rc::from(f32s(bytes).map_err(|e| e.to_string())?))
}

fn indices(bytes: &[u8]) -> Result<Vec<u32>, String> {
    crate::bin_arrays::u32s(bytes).map_err(|e| e.to_string())
}

/// `Object.fromEntries(Object.entries(models).map(([k, m]) => [k, m.parts]))`.
fn parts_records(models: Option<&Value>) -> Value {
    let mut out: Vec<(Rc<str>, Value)> = Vec::new();
    if let Some(o) = models.and_then(Value::as_object) {
        for (k, m) in o.entries() {
            out.push((Rc::from(k), m.get("parts").cloned().unwrap_or(Value::Null)));
        }
    }
    Value::Object(Rc::new(Object::from_written(out)))
}

/// 2005 variant of [`parts_records`] that accepts flat part arrays alongside
/// rig objects (`{ parts, bones, ... }`).
fn parts_records_swbf2(models: Option<&Value>) -> Value {
    let mut out: Vec<(Rc<str>, Value)> = Vec::new();
    if let Some(o) = models.and_then(Value::as_object) {
        for (k, m) in o.entries() {
            let parts = if m.as_array().is_some() {
                m.clone()
            } else {
                m.get("parts").cloned().unwrap_or(Value::Null)
            };
            out.push((Rc::from(k), parts));
        }
    }
    Value::Object(Rc::new(Object::from_written(out)))
}

/// routeWords(bin, routes).
pub fn route_words(bin: Option<&[u8]>, routes: Option<&Value>) -> Option<Result<Vec<u32>, String>> {
    let routes = routes.filter(|r| r.truthy())?;
    let Some(bytes) = bin else { return Some(Err("ai-nav: graph without ai-nav.bin".into())) };
    let offset = match routes.get("byteOffset") {
        None | Some(Value::Null) => 0.0,
        Some(v) => crate::js::to_number(Some(v)),
    };
    let count = crate::js::to_number(routes.get("count"));
    if !(offset >= 0.0 && offset + count * 4.0 <= bytes.len() as f64) {
        return Some(Err(format!("ai-nav: ai-nav.bin holds {} bytes, routes need {}", bytes.len(), offset + count * 4.0)));
    }
    let count = count as usize;
    let at = offset as usize;
    Some(Ok((0..count).map(|i| {
        let o = at + i * 4;
        u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]])
    }).collect()))
}

/// A 2005 droideka's body and the animation bank it moves by.
fn walker_bank(def: &Value) -> Option<(&str, &str)> {
    if def.get("base").and_then(Value::as_str) != Some("walkerdroid") { return None; }
    let model = def.get("model").and_then(Value::as_str)?;
    let bank = def.get("properties").and_then(Value::as_array).and_then(|props| props.iter().find_map(|p| {
        p.at(0).and_then(Value::as_str).filter(|k| k.eq_ignore_ascii_case("AnimationName"))?;
        p.at(1).and_then(Value::as_str)
    }));
    Some((model, bank.unwrap_or(model)))
}

/// The joint tree of the bank `load_clips_by_key` finds under this name: None
/// without a bank. The tree with the bank's exact name, else the first in
/// byte order: files that differ only in the order of names have one
/// fingerprint, so the server and a client must not choose by that order.
fn bank_joints<'a>(meta: &'a Value, bank: &str) -> Option<&'a [Value]> {
    let banks = meta.get("banks").and_then(Value::as_object)?;
    let bank = banks.keys().find(|k| *k == bank).or_else(|| banks.keys().find(|k| k.eq_ignore_ascii_case(bank)))?;
    let tree = meta.get("skeletons").and_then(Value::as_object).and_then(|all| {
        all.entries().filter(|(name, _)| name.eq_ignore_ascii_case(bank)).min_by_key(|(name, _)| (*name != bank, *name))
    });
    Some(tree.and_then(|(_, tree)| tree.get("joints")).and_then(Value::as_array).unwrap_or(&[]))
}

/// The one plan every class on a body asks for, by its joint tree (None for a
/// class that takes the body as it is). Classes that share a tree share the
/// plan: each tree is planned once, and only the first plan is kept.
fn agreed_plan<'a, P: PartialEq>(
    classes: impl Iterator<Item = Option<&'a [Value]>>, mut plan: impl FnMut(&[Value]) -> Result<Option<P>, String>,
) -> Result<Option<P>, String> {
    let mut agreed: Option<Option<P>> = None;
    let mut seen: Vec<&[Value]> = Vec::new();
    for joints in classes {
        let next = match joints {
            Some(joints) if seen.iter().any(|tree| std::ptr::eq(*tree, joints)) => continue,
            Some(joints) => {
                seen.push(joints);
                plan(joints)?
            }
            None => None,
        };
        match &agreed {
            None => agreed = Some(next),
            Some(first) if *first != next => return Err("its classes need different joints".into()),
            Some(_) => {}
        }
    }
    Ok(agreed.flatten())
}

/// Puts back the joints a droideka's body leaves out (`restored_joints`).
/// Every class on a body shares its bones, so the body changes only when all
/// of them ask for the same joints: another class, or another bank, would
/// otherwise take its keys in the wrong frame. A body that cannot be repaired
/// is left as it was.
fn restore_walker_joints(side: &str, units: &crate::value::Object, meta: &Value, actors: &mut [(String, Actor)]) {
    for (key, actor) in actors {
        let Some(model) = key.strip_prefix(side).and_then(|k| k.strip_prefix('/')) else { continue };
        let classes = units.entries().filter(|(_, def)| def.get("model").and_then(Value::as_str) == Some(model))
            .filter_map(|(_, def)| match walker_bank(def) {
                None => Some(None),
                // A droideka without a bank has no keys to move.
                Some((_, bank)) => bank_joints(meta, bank).map(Some),
            });
        match agreed_plan(classes, |joints| actor.restored_joints(joints)) {
            Ok(Some(bones)) => actor.bones = bones,
            Ok(None) => {}
            Err(refused) => eprintln!("{key}: left-out joints not put back: {refused}"),
        }
    }
}

fn bone_names(actor: &Actor) -> Vec<String> {
    actor.bones.iter().map(|b| b.name.clone()).collect()
}

impl Content {
    pub fn build(battle: Battle) -> Result<Content, String> {
        let b = &battle;
        // Weapon packs (game.js 662-666).
        let mut weapon_packs = Vec::new();
        for side in &b.sides {
            let pack = if b.family == GameFamily::Swbf2 {
                model_pack_swbf2(
                    side.weapons.get("models"),
                    &floats(&side.weapon_buf)?,
                    &indices(&side.weapon_index_buf)?,
                    &format!("{}/weapons.json", side.dir),
                )?
            } else {
                model_pack(side.weapons.get("models"), &floats(&side.weapon_buf)?, &indices(&side.weapon_index_buf)?)?
            };
            weapon_packs.push((side.name.clone(), pack));
        }
        let (vehicle_models, vehicle_extras) = match (&b.vehicle_def, &b.vehicle_bufs) {
            (Some(def), Some(bufs)) => (
                Some(model_pack(Some(&parts_records(def.get("models"))), &floats(&bufs.models)?, &indices(&bufs.models_index)?)?),
                Some(model_pack(def.get("extras"), &floats(&bufs.extras)?, &indices(&bufs.extras_index)?)?),
            ),
            _ => (None, None),
        };
        let props_models = match (&b.props, &b.props_buf, &b.props_index_buf) {
            (Some(props), Some(buf), Some(index)) => {
                if b.family == GameFamily::Swbf2 {
                    let records = parts_records_swbf2(props.get("models"));
                    Some(model_pack_swbf2(
                        Some(&records),
                        &floats(buf)?,
                        &indices(index)?,
                        &format!("maps/{}/props.json", b.map),
                    )?)
                } else {
                    let records = parts_records(props.get("models"));
                    Some(model_pack(Some(&records), &floats(buf)?, &indices(index)?)?)
                }
            }
            _ => None,
        };
        let mut weapon_models = ModelMap::default();
        let mut weapon_model_sources: Vec<(String, String)> = Vec::new();
        for (i, (side, pack)) in weapon_packs.iter().enumerate() {
            for (name, parts) in pack.iter() {
                // The played side's pack is the Map itself; the others fill in.
                if i == 0 || !weapon_models.has(name) {
                    if !weapon_models.has(name) {
                        weapon_model_sources.push((name.to_string(), format!("weapons/{side}")));
                    }
                    weapon_models.set(name, parts.clone());
                }
            }
        }
        if let Some(extras) = &vehicle_extras {
            for (name, parts) in extras.iter() {
                if !weapon_models.has(name) {
                    weapon_model_sources.push((name.to_string(), "vehicles/extras".into()));
                    weapon_models.set(name, parts.clone());
                }
            }
        }
        // Bodies and their clips (clipsFor: one bank a skeleton).
        let mut actors = Vec::new();
        let mut body_clips = Vec::new();
        let mut unit_clips = Vec::new();
        let mut unit_anim_stats = Vec::new();
        let mut swbf2_walker_clips: Vec<(String, Clips)> = Vec::new();
        if let Some(swbf2) = b.swbf2.as_ref() {
            let common_floats = floats(&swbf2.common_anim_bin)?;
            let common_bank_names: Vec<String> = swbf2
                .common_anim_banks
                .get("banks")
                .and_then(Value::as_object)
                .map(|o| o.keys().filter(|k| crate::clips::human_partition(k)).map(str::to_string).collect())
                .unwrap_or_default();
            let mut side_floats: HashMap<&str, (&Value, Rc<[f32]>)> = HashMap::new();
            for (sname, meta, bin) in &swbf2.side_anim_banks {
                side_floats.insert(sname.as_str(), (meta, floats(bin)?));
            }
            for (key, files) in &b.bodies {
                let actor = build_actor(&files.def, &f32s(&files.buf).map_err(|e| e.to_string())?)?;
                let names = bone_names(&actor);
                let common_clips = if crate::battle::has_human_upper_body_bones(&names) {
                    load_clips_by_crc(
                        &swbf2.common_anim_banks,
                        &common_floats,
                        &common_bank_names,
                        &names,
                        &HashMap::new(),
                    )?
                    .0
                } else {
                    Clips::default()
                };
                body_clips.push((key.clone(), Rc::new(common_clips)));
                actors.push((key.clone(), actor));
            }
            // Bind per-unit animation sets (common + unit-specific side banks) by bone CRC.
            for side in &b.sides {
                let Some(units) = side.units.as_object() else { continue };
                for (class_name, def) in units.entries() {
                    let Some(model) = def.get("model").and_then(Value::as_str) else { continue };
                    let body_key = format!("{}/{model}", side.name);
                    let Some(actor_idx) = actors.iter().position(|(k, _)| *k == body_key) else { continue };
                    let unit_key = format!("{}/{class_name}", side.name);
                    let names = bone_names(&actors[actor_idx].1);
                    let empty_names = HashMap::new();
                    let extra_names = swbf2
                        .unit_clip_names
                        .iter()
                        .find(|(k, _)| *k == unit_key)
                        .map(|(_, m)| m)
                        .unwrap_or(&empty_names);
                    let unit_banks = swbf2
                        .unit_anim_banks
                        .iter()
                        .find(|(k, _)| *k == unit_key)
                        .map(|(_, list)| list.as_slice())
                        .unwrap_or(&[]);
                    let common_wanted: Vec<String> = unit_banks
                        .iter()
                        .filter(|bn| {
                            swbf2
                                .common_anim_banks
                                .get("banks")
                                .and_then(Value::as_object)
                                .is_some_and(|o| o.keys().any(|k| k.eq_ignore_ascii_case(bn)))
                        })
                        .cloned()
                        .collect();
                    let (mut merged, mut stats) = load_clips_by_crc(
                        &swbf2.common_anim_banks,
                        &common_floats,
                        &common_wanted,
                        &names,
                        extra_names,
                    )?;
                    if let Some((s_meta, s_fl)) = side_floats.get(side.name.as_str()) {
                        let side_wanted: Vec<String> = unit_banks
                            .iter()
                            .filter(|bn| {
                                s_meta
                                    .get("banks")
                                    .and_then(Value::as_object)
                                    .is_some_and(|o| o.keys().any(|k| k.eq_ignore_ascii_case(bn)))
                            })
                            .cloned()
                            .collect();
                        if !side_wanted.is_empty() {
                            let (overlay, s_stats) =
                                load_clips_by_crc(s_meta, s_fl, &side_wanted, &names, extra_names)?;
                            merged = merge_clips(&merged, &overlay);
                            stats.banks.extend(s_stats.banks);
                            stats.clips += s_stats.clips;
                            stats.matched_tracks += s_stats.matched_tracks;
                            stats.unmatched_tracks += s_stats.unmatched_tracks;
                        }
                    }
                    let rc = Rc::new(merged);
                    // Update the body's clip bank when this unit added side-specific clips.
                    if !stats.banks.is_empty() {
                        body_clips[actor_idx].1 = Rc::clone(&rc);
                    }
                    unit_clips.push((unit_key.clone(), rc));
                    unit_anim_stats.push((unit_key, stats));
                }
            }
            // A droideka walks by its own bank, as the 2004 game's does: the 2005 bank names its clips
            // by CRC, so they are found by the walker's clip names.
            let walker_names: HashMap<String, Vec<String>> = DROIDEKA_CLIPS.iter()
                .map(|name| (crate::zero_hash::crc_hex(name), vec![(*name).to_string()])).collect();
            for side in &b.sides {
                let Some(units) = side.units.as_object() else { continue };
                let Some((meta, side_fl)) = side_floats.get(side.name.as_str()) else { continue };
                restore_walker_joints(&side.name, units, meta, &mut actors);
                for (class_name, def) in units.entries() {
                    let Some((model, bank)) = walker_bank(def) else { continue };
                    let body_key = format!("{}/{model}", side.name);
                    let Some((_, actor)) = actors.iter().find(|(k, _)| *k == body_key) else { continue };
                    let (clips, stats) = load_clips_by_key(meta, side_fl, &[bank.to_string()], &actor.joint_keys(), &walker_names)?;
                    if !stats.banks.is_empty() {
                        swbf2_walker_clips.push((format!("{}/{class_name}", side.name), clips));
                    }
                }
            }
        } else {
            let anim_floats = floats(&b.anim_buf)?;
            let mut banks: Vec<(String, Rc<Clips>)> = Vec::new();
            for (key, files) in &b.bodies {
                let actor = build_actor(&files.def, &f32s(&files.buf).map_err(|e| e.to_string())?)?;
                let names = bone_names(&actor);
                let bank_key = names.join(",");
                let bank = match banks.iter().find(|(k, _)| *k == bank_key) {
                    Some((_, bank)) => bank.clone(),
                    None => {
                        let bank = Rc::new(load_clips(&b.anim_meta, &anim_floats, Some(&names))?);
                        banks.push((bank_key, bank.clone()));
                        bank
                    }
                };
                body_clips.push((key.clone(), bank));
                actors.push((key.clone(), actor));
            }
        }
        // Droideka classes: their own clips on their bodies (buildBody).
        let mut walker_clips = swbf2_walker_clips;
        for side in &b.sides {
            let Some(units) = side.units.as_object() else { continue };
            for (class, def) in units.entries() {
                if def.get("base").and_then(Value::as_str) != Some("walkerdroid") {
                    continue;
                }
                let model = def.get("model").and_then(Value::as_str).unwrap_or("undefined");
                let clips = def.get("clips").and_then(Value::as_str).unwrap_or("undefined");
                let actor = actors.iter().find(|(k, _)| *k == format!("{}/{model}", side.name)).map(|(_, a)| a);
                let walker = b.walkers.iter().find(|(k, _)| *k == format!("{}/{clips}", side.name)).map(|(_, w)| w);
                if let (Some(actor), Some(walker)) = (actor, walker) {
                    let bank = load_clips(&walker.meta, &floats(&walker.buf)?, Some(&bone_names(actor)))?;
                    walker_clips.push((format!("{}/{class}", side.name), bank));
                }
            }
        }
        let collision = match b.swbf2.as_ref() {
            Some(swbf2) => swbf2.map_admission.collision.clone(),
            None => MapCollision::load(&b.coll_buf, &b.coll_index_buf, &b.coll_poly_buf, &b.ground_buf, &b.ground_index_buf)
                .map_err(|e| format!("maps/{} collision: {e}", b.map))?,
        };
        // The vehicle pack's templates (vehicles.js 1971-2004).
        let mut vehicle_templates = Vec::new();
        let mut vehicle_blockers = None;
        if let (Some(def), Some(models)) = (&b.vehicle_def, &vehicle_models) {
            let animation_floats: Rc<[f32]> = match &b.vehicle_bufs.as_ref().and_then(|v| v.animations.clone()) {
                Some(bytes) => floats(bytes)?,
                None => Rc::from(Vec::new()),
            };
            for (name, rig) in def.get("models").and_then(Value::as_object).map(|o| o.entries().collect::<Vec<_>>()).unwrap_or_default() {
                let col = def.get("collision").and_then(|c| c.get(name)).ok_or_else(|| format!("vehicle {name} has no collision"))?;
                let shape = json_shape(col);
                let parts = models.get(name).cloned().unwrap_or_default();
                let wheel_radii = crate::derived::wheel_radii(&parts);
                let muzzle_tips = crate::derived::vehicle_muzzle_tips(rig, &parts)?;
                let clips = match def.get("animations").and_then(|a| a.get(name)).filter(|m| m.truthy()) {
                    Some(meta) => {
                        let names: Vec<String> = crate::derived::rig_bones(rig).into_iter().map(|b| b.name).collect();
                        let mut clips = load_clips(meta, &animation_floats, Some(&names))?;
                        keep_last_tracks(&mut clips);
                        Some(clips)
                    }
                    None => None,
                };
                // A flyer with a takeoff clip stands on its gear (vehicles.js 2002-2004).
                let gear_foot = match clips.as_ref().and_then(|c| c.get("takeoff")) {
                    Some(takeoff) => crate::gear::gear_foot(rig, &crate::gear::vehicle_batches(rig, &parts), takeoff),
                    None => None,
                };
                vehicle_templates.push(VehicleTemplate { name: name.to_string(), rig: rig.clone(), parts, shape, clips, wheel_radii, muzzle_tips, gear_foot });
            }
            if let Some(blockers) = def.get("blockers").filter(|x| x.truthy()) {
                let has = blockers.get("indices").and_then(Value::as_array).map(|a| !a.is_empty()).unwrap_or(false);
                if has {
                    vehicle_blockers = Some(json_shape(blockers));
                }
            }
        }
        // The props' bodies (props.js 1486-1539) and clips (clipsFor).
        let mut prop_bodies = Vec::new();
        let mut prop_clips: Vec<(String, Option<Clips>)> = Vec::new();
        if let Some(props) = &b.props {
            // 1229-1231: present with props_collision.bin; a missing
            // index or polygon file is `new Uint32Array(null)`, empty.
            let named = |e: String| format!("maps/{} props collision: {e}", b.map);
            let triangles = match &b.props_coll_buf {
                Some(p) => Some((
                    floats(p).map_err(named)?,
                    match &b.props_coll_index_buf { Some(i) => indices(i).map_err(named)?, None => Vec::new() },
                    match &b.props_coll_poly_buf { Some(g) => indices(g).map_err(named)?, None => Vec::new() },
                )),
                None => None,
            };
            let models = props.get("models");
            let anim_floats: Option<Rc<[f32]>> = match &b.props_anim_buf {
                Some(bytes) => Some(floats(bytes)?),
                None => None,
            };
            let mut clips_for = |model: &str| -> Result<(), String> {
                if prop_clips.iter().any(|(m, _)| m == model) {
                    return Ok(());
                }
                let meta = props.get("animations").and_then(|a| a.get(model)).filter(|m| m.truthy());
                let clips = match (meta, &anim_floats) {
                    (Some(meta), Some(fl)) => {
                        let names: Vec<String> = models
                            .and_then(|m| m.get(model))
                            .and_then(|m| m.get("bones"))
                            .and_then(Value::as_array)
                            .unwrap_or(&[])
                            .iter()
                            .map(|b| b.get("name").and_then(Value::as_str).unwrap_or("").to_string())
                            .collect();
                        Some(load_clips(meta, fl, Some(&names))?)
                    }
                    _ => None,
                };
                prop_clips.push((model.to_string(), clips));
                Ok(())
            };
            if b.family == GameFamily::Swbf2 {
                let prop_masks: &[u8] = b
                    .swbf2
                    .as_ref()
                    .and_then(|s| s.map_admission.props_coll_mask_buf.as_deref())
                    .unwrap_or(&[]);
                if let Some((p, ix, _)) = triangles.as_ref() {
                    if !p.len().is_multiple_of(3) {
                        return Err(format!("maps/{}/props_collision.bin: vertex count is not a multiple of 3 floats", b.map));
                    }
                    if !ix.len().is_multiple_of(3) {
                        return Err(format!("maps/{}/props_collision_index.bin: index count is not a multiple of 3", b.map));
                    }
                }
                for (i, desc) in props
                    .get("instances")
                    .and_then(Value::as_array)
                    .unwrap_or(&[])
                    .iter()
                    .enumerate()
                {
                    let model = desc.get("model").and_then(Value::as_str).unwrap_or("undefined");
                    if models.and_then(|m| m.get(model)).map(Value::truthy) != Some(true) {
                        continue;
                    }
                    let base = desc.get("base").and_then(Value::as_str).unwrap_or("");
                    let inst_name = desc.get("name").and_then(Value::as_str).unwrap_or(model);
                    let world_animated = desc.get("asteroidMotion").is_some() || b.swbf2.as_ref().is_some_and(|s| {
                        s.map_admission.world_animations.animates_object(inst_name)
                    });
                    let matrix_arr = desc
                        .get("matrix")
                        .and_then(Value::as_array)
                        .filter(|m| m.len() >= 16)
                        .ok_or_else(|| format!("maps/{}/props.json: instance '{inst_name}' has no 16-element matrix", b.map))?;
                    let mut matrix = [0.0f64; 16];
                    for (k, slot) in matrix.iter_mut().enumerate() {
                        let v = crate::js::to_number(matrix_arr.get(k));
                        if !v.is_finite() {
                            return Err(format!("maps/{}/props.json: instance '{inst_name}' matrix[{k}] is non-finite", b.map));
                        }
                        *slot = v;
                    }
                    let bake = |look: &str, range: Option<&Value>| -> Result<Option<BodyTriangles>, String> {
                        let Some(range) = range.filter(|r| r.truthy()) else {
                            return Ok(None);
                        };
                        let Some((p, ix, pg)) = triangles.as_ref() else {
                            return Err(format!("maps/{}/props_collision.bin: missing buffer for instance '{inst_name}' ({look})", b.map));
                        };
                        let label = format!("maps/{}/props.json instance '{inst_name}' ({look})", b.map);
                        if world_animated {
                            range_shape_local_swbf2(p, ix, pg, prop_masks, range, &label)
                        } else {
                            range_shape_transformed_swbf2(p, ix, pg, prop_masks, range, &matrix, &label)
                        }
                    };
                    match base {
                        "trap" => {
                            clips_for(model)?;
                        }
                        "animatedprop" | "door" => {
                            prop_bodies.push(PropBodies {
                                instance: i,
                                world_animated,
                                built: bake("built", desc.get("collision"))?,
                                destroyed: None,
                                unbuilt: None,
                            });
                            clips_for(model)?;
                        }
                        "powerupstation" | "armedbuilding" | "commandpost" | "destructablebuilding"
                        | "remoteterminal" | "prop" | "asteroid" => {
                            if base == "commandpost" {
                                clips_for(model)?;
                            }
                            prop_bodies.push(PropBodies {
                                instance: i,
                                world_animated,
                                built: bake("built", desc.get("collision"))?,
                                destroyed: bake("destroyed", desc.get("destroyed").and_then(|d| d.get("collision")))?,
                                unbuilt: bake("unbuilt", desc.get("unbuilt").and_then(|d| d.get("collision")))?,
                            });
                        }
                        _ => {}
                    }
                }
            } else {
                for (i, desc) in props.get("instances").and_then(Value::as_array).unwrap_or(&[]).iter().enumerate() {
                    let model = desc.get("model").and_then(Value::as_str).unwrap_or("undefined");
                    if models.and_then(|m| m.get(model)).map(Value::truthy) != Some(true) {
                        continue;
                    }
                    let base = desc.get("base").and_then(Value::as_str).unwrap_or("");
                    let body = |range: Option<&Value>| -> Option<BodyTriangles> {
                        let (p, ix, pg) = triangles.as_ref()?;
                        range_shape(p, ix, pg, range?)
                    };
                    match base {
                        "trap" => {
                            clips_for(model)?;
                        }
                        "animatedprop" | "door" => {
                            prop_bodies.push(PropBodies { instance: i, world_animated: false, built: body(desc.get("collision")), destroyed: None, unbuilt: None });
                            clips_for(model)?;
                        }
                        "powerupstation" | "armedbuilding" | "commandpost" => {
                            if base == "commandpost" {
                                clips_for(model)?;
                            }
                            prop_bodies.push(PropBodies {
                                instance: i,
                                world_animated: false,
                                built: body(desc.get("collision")),
                                destroyed: body(desc.get("destroyed").and_then(|d| d.get("collision"))),
                                unbuilt: body(desc.get("unbuilt").and_then(|d| d.get("collision"))),
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
        // spawnPlacedItems.
        let mut placed_items = Vec::new();
        for (index, entry) in b.props.as_ref().and_then(|p| p.get("items")).and_then(Value::as_array).unwrap_or(&[]).iter().enumerate() {
            let Some(item) = entry.get("item").filter(|i| i.truthy()) else { continue };
            let Some(matrix) = entry.get("matrix").and_then(Value::as_array).filter(|m| m.len() == 16) else { continue };
            let e = |i: usize| crate::js::to_number(matrix.get(i));
            let team = match entry.get("team") {
                Some(t) if t.truthy() => t.clone(),
                _ => Value::Number(0.0),
            };
            placed_items.push(PlacedItem {
                index,
                item: item.clone(),
                position: crate::three::Vector3::new(e(12), e(13), e(14)),
                yaw: crate::js::js_atan2(e(8), e(10)),
                team,
            });
        }
        let death_regions = death_regions(&b.world);
        let route_words = route_words(b.nav_bin.as_deref(), b.nav.as_ref().and_then(|n| n.get("graph")).filter(|g| g.truthy()).and_then(|g| g.get("routes")));
        Ok(Content {
            weapon_packs,
            vehicle_models,
            vehicle_extras,
            props_models,
            weapon_models,
            weapon_model_sources,
            actors,
            body_clips,
            unit_clips,
            unit_anim_stats,
            walker_clips,
            collision,
            vehicle_templates,
            vehicle_blockers,
            prop_bodies,
            prop_clips,
            death_regions,
            route_words,
            placed_items,
            battle,
        })
    }

    pub fn actor(&self, key: &str) -> Option<&Actor> {
        self.actors.iter().find(|(k, _)| k == key).map(|(_, a)| a)
    }
}

#[cfg(test)]
mod craft_rig_tests {
    use super::*;

    // An invented craft: a root, a strut bone 1.5 m below it (a child listed
    // before its parent), and a part on each: the floor is the strut part's
    // lowest vertex in the model's space.
    #[test]
    fn a_craft_models_floor_is_its_lowest_vertex_at_bind_pose() {
        let rigs = crate::json::parse_bytes(br#"{"models":{"Sled":{"bones":[
            {"name":"strut","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,-1.5,0,1]},
            {"name":"Root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}],
            "parts":[{"bone":"root","vertexOffset":0,"vertexCount":1},{"bone":"STRUT","vertexOffset":32,"vertexCount":2}]}}}"#).unwrap();
        let vertices: [[f32; 8]; 3] = [[0.0, -0.4, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], [2.0, -0.25, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0], [0.0, 0.5, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]];
        let buf: Vec<u8> = vertices.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
        let floors = craft_model_floors(&rigs, &buf).unwrap();
        assert_eq!(floors.len(), 1);
        assert_eq!(floors[0].0, "sled");
        assert!((floors[0].1 - -1.75).abs() < 1e-6, "{}", floors[0].1);
        // A part reaching past the buffer is an error, not a silent floor.
        assert!(craft_model_floors(&rigs, &buf[..64]).is_err());
    }

    #[test]
    fn parked_contact_uses_the_lowered_piston_but_ignores_the_clip_root_lift() {
        let rigs = crate::json::parse_bytes(br#"{"models":{"sled":{"bones":[
            {"name":"dummy_root","parent":-1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]},
            {"name":"piston","parent":0,"local":[1,0,0,0,0,1,0,0,0,0,1,0,0,-1,0,1]}],
            "parts":[{"joints":[0,1,0],"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3}]}}}"#).unwrap();
        let units = crate::json::parse_bytes(br#"{"ship":{"base":"flyer","model":"sled",
            "properties":[["AnimationName","gear"]]}}"#).unwrap();
        let meta = crate::json::parse(&format!(r#"{{"banks":{{"gear":{{"clips":[{{"crc":"{}",
            "tracks":[0,1],"frames":1,"offset":0}}]}}}}}}"#, crate::zero_hash::crc_hex("takeoff"))).unwrap();
        let mut vertices = [0_f32; 24];
        vertices[9] = -1.25;
        let buf: Vec<_> = vertices.into_iter().flat_map(f32::to_le_bytes).collect();
        let index: Vec<_> = [0_u32,1,2].into_iter().flat_map(u32::to_le_bytes).collect();
        let bank: Vec<_> = [0_f32,0.,0.,1.,0.,5.,0., 0.,0.,0.,1.,0.,-3.,0.].into_iter().flat_map(f32::to_le_bytes).collect();
        let parked = parked_craft(&units, "side", &rigs, &buf, &index, &meta, &bank, true).unwrap();
        assert_eq!(parked.floors, [("sled".into(), -1.25), ("side/ship".into(), -3.25)]);
        // The drawn hull stands as the craft does: its piston lowered, its root where it was bound.
        assert_eq!(parked.hulls, [ParkedHull {
            craft: "side/ship".into(), positions: vec![0., 0., 0., 0., -3.25, 0., 0., 0., 0.], indices: vec![0, 1, 2],
        }]);
        // A battle on the ground has no use for the drawn hulls, only for the heights.
        let ground = parked_craft(&units, "side", &rigs, &buf, &index, &meta, &bank, false).unwrap();
        assert_eq!((ground.floors, ground.hulls), (parked.floors, vec![]));
    }

    fn part(texture: &str) -> crate::models::Part {
        crate::models::Part {
            data: vec![0.0; 8],
            index: vec![],
            sphere_center: crate::three::Vector3::new(0.0, 0.0, 0.0),
            sphere_radius: 0.0,
            record: crate::json::parse_bytes(format!(r#"{{"texture":"{texture}"}}"#).as_bytes()).unwrap(),
        }
    }

    #[test]
    fn a_vehicle_with_no_drawn_parts_in_its_pack_is_drawn_from_its_models_rig() {
        let rigs = vec![CraftRig {
            class: "made_up_tank_class".into(),
            model: "made_up_tank".into(),
            bones: Value::Null,
            parts: vec![part("hull"), part("turret")],
            takeoff: None,
        }];
        let (name, drawn, bind) = CraftRig::drawn_parts("Made_Up_Tank", &[], &rigs);
        assert!(std::ptr::eq(bind.unwrap(), &rigs[0].bones));
        assert_eq!((name.as_str(), drawn.len()), ("hullrig:made_up_tank", 2));
        // A pack with its own parts (every 2004 vehicle) keeps them and its name.
        let own = vec![part("pack")];
        let (name, drawn, bind) = CraftRig::drawn_parts("made_up_tank", &own, &rigs);
        assert!(bind.is_none());
        assert_eq!((name.as_str(), drawn.len()), ("made_up_tank", 1));
        // No rig for the model: nothing new to draw.
        let (name, drawn, bind) = CraftRig::drawn_parts("made_up_walker", &[], &rigs);
        assert!(bind.is_none());
        assert_eq!((name.as_str(), drawn.len()), ("made_up_walker", 0));
    }
}

#[cfg(test)]
mod walker_plan_tests {
    use super::*;

    #[test]
    fn classes_that_share_a_bank_share_one_repair_plan() {
        let trees = [vec![Value::Null], vec![Value::Null; 2]];
        let mut built = 0;
        let mut ask = |classes: Vec<Option<&[Value]>>| {
            built = 0;
            let plan = agreed_plan(classes.into_iter(), |joints| { built += 1; Ok(Some(joints.len().min(1))) });
            (plan, built)
        };
        assert_eq!(ask(vec![Some(&trees[0]); 1000]), (Ok(Some(1)), 1));
        assert_eq!(ask(vec![Some(&trees[0]), Some(&trees[1]), Some(&trees[0])]), (Ok(Some(1)), 2));
        assert!(ask(vec![Some(&trees[0]), None]).0.is_err());
        assert_eq!(ask(vec![None, None]), (Ok(None), 0));
    }
}

#[cfg(test)]
mod shared_model_tests {
    use super::*;
    use crate::battle::{FetchLog, RosterReport, SideFiles, Swbf2Battle, VehicleBufs};
    use crate::json::parse;
    use crate::mission::{Policy, Query};

    // A cargo walker whose clip moves its mast and an armed one that turns the same mast as its turret.
    const LOCAL: &str = "[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]";
    const POINTS: &str = "[[-2,0,0],[1,0,0],[0,1,0]]";

    fn battle(family: GameFamily) -> Battle {
        let (empty, none) = (|| parse("{}").unwrap(), || Rc::<[u8]>::from([]));
        Battle {
            family, map: "zed1".into(), query_text: String::new(), query: Query::parse(""), map_data: empty(), anim_meta: empty(),
            common: empty(), effects: empty(), world: empty(),
            policy: Policy { screen: false, side: "zed".into(), class_name: "trooper".into(), team: 1.0, post: None },
            side: "zed".into(), unit: "trooper".into(), soldier_def: empty(), anim_buf: none(), coll_buf: none(), coll_index_buf: none(),
            coll_poly_buf: none(), ground_buf: none(), ground_index_buf: none(), side_fx: None, props: None, props_buf: None,
            props_index_buf: None, props_coll_buf: None, props_coll_index_buf: None, props_coll_poly_buf: None, props_anim_buf: None,
            vehicle_dir: String::new(), vehicle_def: None, vehicle_bufs: None, sides: vec![], bodies: vec![], walkers: vec![], nav: None,
            ai_mission: None, class_data: vec![], nav_bin: None, fetched: FetchLog::default(), swbf2: None,
        }
    }

    fn keys() -> Rc<[u8]> {
        Rc::from([[0.0_f32, 0.0, 0.0, 1.0, 0.0, -2.0, 0.0]; 2].concat().iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>())
    }

    fn battle_2004(order: [&str; 2]) -> Battle {
        let class = |name: &str| match name {
            "cargo" => r#""cargo":{"base":"walker","model":"zed","seats":[]}"#,
            _ => r#""armed":{"base":"commandwalker","model":"zed","seats":[{"settings":{"TurretNodeName":"Mast"},"weapons":[]}]}"#,
        };
        let mut b = battle(GameFamily::Swbf1);
        b.vehicle_def = Some(parse(&format!(r#"{{"classes":{{{},{}}},
            "models":{{"zed":{{"bones":[{{"name":"root","parent":-1,"local":{LOCAL}}},{{"name":"mast","parent":0,"local":{LOCAL}}}],"parts":[]}}}},
            "collision":{{"zed":{{"positions":[],"indices":[]}}}},
            "animations":{{"zed":{{"fps":30,"clips":{{"death01":{{"frames":1,"flags":0,"offset":0,"tracks":[0,1],"travel":[0,0,0]}}}}}}}}}}"#,
            class(order[0]), class(order[1]))).unwrap());
        let none = Rc::<[u8]>::from([]);
        b.vehicle_bufs = Some(VehicleBufs { models: none.clone(), models_index: none.clone(), extras: none.clone(), extras_index: none, animations: Some(keys()) });
        b
    }

    fn battle_2005(order: [&str; 2]) -> Battle {
        let mut files = crate::files::MemFiles::default();
        files.insert("maps/zed1/map.json", format!(r#"{{"family":"swbf2","bounds":{{"min":[-50,-50,-50],"max":[50,50,50]}},
            "meshes":[],"lights":[],"regions":[],"deathRegions":[],"paths":[],"spawns":{{}},"commandPosts":[],"layers":{{}},
            "missions":{{"zed1_con":{{"layers":[],"sides":{{}}}}}},
            "placedObjects":[{{"name":"pad","class":"pad","base":"vehiclespawn","matrix":{LOCAL},"position":[0,0,0],
                "properties":[["ClassRepATK","{}"],["ClassCISDEF","{}"]]}}]}}"#, order[0], order[1]).into_bytes());
        files.insert("maps/zed1/vehicles/vehicles.json", format!(r#"{{"version":1,"models":{{"zed":{{
            "skeleton":[{{"name":"root","parent":null,"local":{LOCAL}}},{{"name":"mast","parent":0,"local":{LOCAL}}}],
            "primitives":[{{"name":"plate","mask":0,"kind":4,"positions":{POINTS},"indices":[0,1,2]}}]}}}},
            "classes":{{"cargo":{{"model":"zed"}},"armed":{{"model":"zed"}}}}}}"#).into_bytes());
        let admission = crate::map::MapAdmission::load(&files, GameFamily::Swbf2, "zed1", Some("zed1_con"), &[]).unwrap();
        let empty = || parse("{}").unwrap();
        let crc = crate::zero_hash::crc_hex;
        let bank = parse(&format!(r#"{{"fps":30,"banks":{{"zed":{{"clips":[{{"crc":"{}","frames":1,"offset":0,"flags":0,"tracks":["{}","{}"]}}]}}}}}}"#,
            crc("death01"), crc("root"), crc("mast"))).unwrap();
        let units = parse(r#"{"cargo":{"base":"walker","properties":[["WALKERSECTION","BODY"]]},
            "armed":{"base":"walker","properties":[["WALKERSECTION","BODY"],["TurretNodeName","Mast"]]}}"#).unwrap();
        let mut b = battle(GameFamily::Swbf2);
        b.sides.push(SideFiles { name: "zed".into(), dir: "/sides/zed".into(), units_file: empty(), units, items: empty(), weapons: empty(),
            fire_points: empty(), weapon_buf: Rc::from([]), weapon_index_buf: Rc::from([]), fx: None });
        b.swbf2 = Some(Rc::new(Swbf2Battle {
            map_admission: Rc::new(admission), common_anim_banks: empty(), common_anim_bin: Rc::from([]),
            side_anim_banks: vec![("zed".into(), bank, keys())], craft_model_floors: vec![], parked_hulls: vec![],
            unit_anim_banks: vec![], unit_clip_names: vec![], roster: RosterReport::default(),
        }));
        let teams = crate::vehicle_swbf2::TeamSetup { factions: [Some("rep".into()), Some("cis".into())] };
        crate::vehicle_swbf2::attach(&mut b, &teams).unwrap();
        b
    }

    #[test]
    fn two_walkers_of_one_model_each_keep_their_own_animation() {
        for order in [["cargo", "armed"], ["armed", "cargo"]] {
            for battle in [battle_2004(order), battle_2005(order)] {
                let family = battle.family;
                let content = Content::build(battle).unwrap();
                let tracks = |name: &str| {
                    let class = content.battle.vehicle_def.as_ref().unwrap().get("classes").unwrap().get(name).unwrap();
                    let model = class.get("model").and_then(Value::as_str).unwrap();
                    let template = content.vehicle_templates.iter().find(|t| t.name == model).unwrap();
                    template.clips_of(class).unwrap().get("death01").unwrap().tracks.clone()
                };
                assert_eq!(tracks("cargo"), [0.0, 1.0], "{family:?} {order:?}: its mast falls with its clip");
                assert_eq!(tracks("armed"), [0.0, -1.0], "{family:?} {order:?}: its turret is left to the aim");
            }
        }
    }
}
