//! gameplay-only fingerprint. Native and browser clients
//! hash their own prepared files; a server's advertised digest never substitutes
//! for missing local content. Text formatting and incidental bone order do not
//! change the agreement that gates spawning.
use bfe_content::{files::{Files,Stamp},json,map::pick_swbf2_mission_strict,mission::{Query,select_mission,utf16_cmp},GameFamily,Value};
use sha2::{Sha256,Digest};
use std::{collections::{BTreeMap,BTreeSet},rc::Rc,sync::{atomic::Ordering,Mutex,PoisonError}};
mod scripts;
pub mod compare;
pub mod play;
mod order;
mod geometry;
fn digest(bytes:&[u8])->String{hex(&Sha256::digest(bytes))}
fn hex(digest:&[u8])->String{digest.iter().map(|n|format!("{n:02x}")).collect()}
fn string(text:&str,out:&mut String){out.push_str(&serde_json::to_string(text).expect("UTF-8 JSON string"));}
fn canonical(value:&Value,out:&mut String,depth:usize)->Result<(),String>{
    if depth>256{return Err("gameplay content nesting exceeds bounds".into());}
    match value{
        Value::Null=>out.push_str("null"),Value::Bool(v)=>out.push_str(if *v{"true"}else{"false"}),
        Value::Number(v)=>{if !v.is_finite(){return Err("invalid gameplay JSON number".into());}
            if *v==0.&&v.is_sign_negative(){out.push_str("-0");}else{out.push_str(&jsrt::numfmt::number_to_string(*v));}},
        Value::String(v)=>string(v,out),Value::Array(values)=>{out.push('[');for (i,v)in values.iter().enumerate(){if i>0{out.push(',');}canonical(v,out,depth+1)?;}out.push(']');},
        Value::Object(values)=>{let mut keys=values.keys().collect::<Vec<_>>();keys.sort_by(|a,b|utf16_cmp(a,b));out.push('{');
            for (i,key)in keys.iter().enumerate(){if i>0{out.push(',');}string(key,out);out.push(':');canonical(values.get(key).unwrap(),out,depth+1)?;}out.push('}');},
    }Ok(())
}
/// The digest of a JSON file's canonical text, from its bytes; its values are built only to say
/// what is wrong with a file that has none.
fn json_digest(bytes:&[u8])->Result<String,String>{
    let mut hash=Sha256::new();
    if json::canonical(bytes,|text|hash.update(text)){Ok(hex(&hash.finalize()))}else{Ok(digest(&serialize(&parsed(bytes)?)?))}
}
fn serialize(value:&Value)->Result<Vec<u8>,String>{let mut out=String::new();canonical(value,&mut out,0)?;Ok(out.into_bytes())}
fn parsed(bytes:&[u8])->Result<Value,String>{json::parse_bytes(bytes).map_err(|e|e.to_string())}
// Animation tracks name their bones in the fingerprint. Importers may rebase
// the global table while leaving every named track and clip byte unchanged.
fn animation_bytes(bytes:&[u8])->Result<Vec<u8>,String>{
    let value=parsed(bytes)?;let bones=value.get("bones").and_then(Value::as_array).ok_or("invalid animation bones")?;
    let mut names=Vec::with_capacity(bones.len());let mut unique=BTreeSet::new();for bone in bones{let name=bone.as_str().ok_or("invalid animation bone")?;if !unique.insert(name){return Err("duplicate animation bone".into());}names.push(name);}
    let clips=value.get("clips").and_then(Value::as_object).ok_or("invalid animation clips")?;let mut transformed=Vec::new();
    for (name,clip)in clips.entries(){let mut object=clip.as_object().ok_or("invalid animation clip")?.clone();let tracks=clip.get("tracks").and_then(Value::as_array).ok_or("invalid animation tracks")?;
        let mut named=Vec::with_capacity(tracks.len());for track in tracks{let n=track.as_f64().ok_or("invalid animation track")?;if n<0.||n.fract()!=0.||n>=names.len()as f64{return Err("invalid animation track".into());}named.push(Value::str(names[n as usize]));}
        object.set(Rc::from("tracks"),Value::Array(Rc::new(named)));transformed.push((Rc::from(name),Value::Object(Rc::new(object))));}
    names.sort_by(|a,b|utf16_cmp(a,b));let mut object=value.as_object().ok_or("invalid animation table")?.clone();
    object.set(Rc::from("bones"),Value::Array(Rc::new(names.into_iter().map(Value::str).collect())));
    object.set(Rc::from("clips"),Value::Object(Rc::new(bfe_content::value::Object::from_written(transformed))));serialize(&Value::Object(Rc::new(object)))
}
// Aircraft takeoff clips are cosmetic for client compatibility, as in the
// browser fingerprint. Shared walker clips remain part of gameplay agreement.
fn vehicle_bytes(bytes:&[u8])->Result<Vec<u8>,String>{
    let value=parsed(bytes)?;let Some(anims)=value.get("animations").and_then(Value::as_object)else{return serialize(&value);};
    let Some(classes)=value.get("classes").and_then(Value::as_object)else{return serialize(&value);};let mut flyers=BTreeMap::new();
    for def in classes.values(){if let Some(model)=def.get("model").and_then(Value::as_str){let only=flyers.entry(model).or_insert(true);*only&=def.get("base").and_then(Value::as_str)==Some("flyer");}}
    let keep=anims.entries().filter(|(model,_)|!flyers.get(model).copied().unwrap_or(false)).map(|(k,v)|(Rc::from(k),v.clone())).collect();
    let mut object=value.as_object().unwrap().clone();object.set(Rc::from("animations"),Value::Object(Rc::new(bfe_content::value::Object::from_written(keep))));serialize(&Value::Object(Rc::new(object)))
}
fn valid_name(name:&str)->bool{!name.is_empty()&&name.len()<=64&&name.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_'||b==b'-')}
pub fn manifest(files:&dyn Files,query:&str)->Result<Vec<(String,Option<String>)>,String>{manifest_with(files,query,&released_digest)}
/// The digest the released 2004 fingerprint takes of a file at `path` (`vehicles`: the
/// battle's vehicle pack): of the shared animations with their bones by name, the vehicle pack
/// without aircraft takeoff clips, any other JSON as canonical text, the rest as it is.
/// None when the file is missing.
fn released_digest(files:&dyn Files,path:&str,vehicles:&str)->Result<Option<String>,String>{
    let(rule,read):(_,Read)=if path=="/common/anims.json"{("bones",|b|Ok(digest(&animation_bytes(b)?)))}
        else if path==vehicles{("vehicles",|b|Ok(digest(&vehicle_bytes(b)?)))}
        else if path.ends_with(".json"){("json",json_digest)}else{("bytes",|b|Ok(digest(b)))};
    remembered(files,path,rule,read)
}
/// How one kind of file is digested.
type Read=fn(&[u8])->Result<String,String>;
/// The digests of large files by their stamp and the rule they were read by, for the life of the
/// process: one battle's start takes the same ones several times over, and the next battle on its
/// map again.
static DIGESTS:Mutex<BTreeMap<(Stamp,&str),String>>=Mutex::new(BTreeMap::new());
/// The digest `read` takes of the file at `path`, or the one remembered for the same contents.
fn remembered(files:&dyn Files,path:&str,rule:&'static str,read:Read)->Result<Option<String>,String>{
    let held=||DIGESTS.lock().unwrap_or_else(PoisonError::into_inner);
    let known=|files:&dyn Files|files.stamp(path).and_then(|stamp|held().get(&(stamp,rule)).cloned());
    // The map was read without its plants already, and has its stamp; another file gets it here.
    if let Some(known)=known(files){return Ok(Some(known));}
    let Some(bytes)=files.read(path)else{return Ok(None);};
    if let Some(known)=known(files){return Ok(Some(known));}
    let digest=read(&bytes)?;FILE_DIGESTS.fetch_add(usize::from(bytes.len()>=1024*1024),Ordering::Relaxed);
    if let Some(stamp)=files.stamp(path){let mut held=held();if held.len()>=1024{held.clear();}held.insert((stamp,rule),digest.clone());}
    Ok(Some(digest))
}
/// The 2004 manifest: each file a battle's query selects, hashed as `digest_of` reads it.
type FileDigest=dyn Fn(&dyn Files,&str,&str)->Result<Option<String>,String>;
fn manifest_with(files:&dyn Files,query:&str,digest_of:&FileDigest)->Result<Vec<(String,Option<String>)>,String>{
    let query=Query::parse(query);let map=if query.get("map").is_empty(){"nab2"}else{query.get("map")};let side=if query.get("side").is_empty(){"rep"}else{query.get("side")};
    if !valid_name(map)||!valid_name(side){return Err("invalid content selection".into());}
    let world_path=format!("/maps/{map}/map.json");let raw=files.read_played(&world_path).ok_or("missing map content")?;let world=select_mission(&parsed(&raw)?,&query);
    let mission=world.get("mission");let mut sides=BTreeSet::new();sides.insert(side.to_string());
    if let Some(names)=mission.and_then(|m|m.get("sides")).and_then(Value::as_array){for name in names{let name=name.as_str().ok_or("invalid mission side")?;if !valid_name(name){return Err("invalid mission side".into());}sides.insert(name.to_string());}}
    let vehicles=world.get("vehicles").and_then(Value::as_str).unwrap_or("vehicles/vehicles.json");let parts=vehicles.split('/').collect::<Vec<_>>();
    if parts.first()!=Some(&"vehicles")||parts.last()!=Some(&"vehicles.json")||!(parts.len()==2||parts.len()==3&&valid_name(parts[1])){return Err("invalid vehicle pack".into());}
    let mut paths=vec!["/common/common.json".into(),"/common/anims.json".into(),"/common/anims.bin".into()];
    if world.get("family").and_then(Value::as_str) == Some("swbf2") {
        paths.extend(scripts::paths(&world, map)?);
    }
    for name in ["ai-mission.json","ai-nav.json","ai-nav.bin","collision.bin","collision_index.bin","collision_poly.bin","terrain_collision.bin","terrain_collision_index.bin","props.json","props_anims.bin","props_collision.bin","props_collision_index.bin","props_collision_poly.bin",vehicles]{paths.push(format!("/maps/{map}/{name}"));}
    for side in sides{for name in ["units.json","weapons.json","ai.json"]{paths.push(format!("/sides/{side}/{name}"));}}paths.sort();
    let mission_name=mission.and_then(|m|m.get("name")).and_then(Value::as_str).map(str::to_owned);
    let vehicle_path=format!("/maps/{map}/{vehicles}");
    let mut result=vec![(world_path.clone(),digest_of(files,&world_path,&vehicle_path)?),("mission".into(),mission_name)];
    for path in paths{let hash=digest_of(files,&path,&vehicle_path)?.unwrap_or_else(||"missing".into());result.push((path,Some(hash)));}
    result.sort_by(|a,b|utf16_cmp(&a.0,&b.0));Ok(result)
}
pub fn hash(files:&dyn Files,query:&str)->Result<String,String>{let manifest=manifest(files,query)?;let bytes=serde_json::to_vec(&manifest).map_err(|e|e.to_string())?;Ok(format!("bfe-content-sha256-{}",digest(&bytes)))}

fn validate_rel_path(rel: &str, label: &str) -> Result<(), String> {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains('\\')
        || rel.contains(':')
        || rel
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(format!("invalid {label} path"));
    }
    Ok(())
}

fn resolve_swbf2_layer_key(world: &Value, wanted: &str) -> Option<String> {
    let layers = world.get("layers").and_then(Value::as_object)?;
    if layers.has(wanted) {
        return Some(wanted.to_string());
    }
    if let Some(k) = layers.keys().find(|k| k.eq_ignore_ascii_case(wanted)) {
        return Some(k.to_string());
    }
    if let Some(idx_hit) = world
        .get("layerIndex")
        .and_then(Value::as_object)
        .and_then(|idx| {
            idx.get(wanted)
                .or_else(|| {
                    idx.entries()
                        .find(|(k, _)| k.eq_ignore_ascii_case(wanted))
                        .map(|(_, v)| v)
                })
                .and_then(Value::as_str)
        })
    {
        if layers.has(idx_hit) {
            return Some(idx_hit.to_string());
        }
        if let Some(k) = layers.keys().find(|k| k.eq_ignore_ascii_case(idx_hit)) {
            return Some(k.to_string());
        }
    }
    for (k, lv) in layers.entries() {
        if lv
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|n| n.eq_ignore_ascii_case(wanted))
            || lv
                .get("hash")
                .and_then(Value::as_str)
                .is_some_and(|h| h.eq_ignore_ascii_case(wanted))
        {
            return Some(k.to_string());
        }
    }
    None
}

/// Family-aware gameplay manifest.
///
/// For `GameFamily::Swbf1`, delegates directly to [`manifest`] with no changes.
/// For `GameFamily::Swbf2`, hashes the family tag, selected mission, canonical
/// `map.json`, active layer collision and mask streams, base/terrain/prop
/// collision and masks, `props.json`/`props.bin`/`props_anims.bin`, map
/// classes/planning/vehicle pack, common and side gameplay tables
/// (`units.json`, `weapons.json`, `weapons.bin`, `combos.json`, `classes.json`,
/// `ai.json`, `anim_banks.{json,bin}`, referenced actor `.json`/`.bin`), and
/// prepared mission scripts via `scripts::paths`.
/// The parts of `common.json` that only draw or name things: the text a copy
/// reads (in English where its game has English, else in its own language),
/// the language it read, the fonts and the pictures, with the number of the
/// reader that exported the fonts. An upgrade keeps a complete older export
/// without that number, so it would refuse two copies that are otherwise equal.
const SWBF2_COMMON_PRESENTATION: [&str; 5] = ["strings", "language", "fonts", FONT_READER, "textures"];
const FONT_READER: &str = "fontCatalogVersion";
const SWBF2_COMMON: &str = "/common/common.json";

/// A prepared 2005 file as the fingerprint reads it: without what only draws
/// or names things, so that copies whose text differs (another language, the
/// same game sold elsewhere) prepare the same fingerprint. Measured on one
/// copy prepared with its English text and again with its French text: the
/// fingerprinted files differ in exactly `common.json`'s text and language and
/// the sides' `displayName`s. Nothing the simulation or the wire needs is in
/// them: an online 2005 client runs no world (it predicts its own soldier from
/// his class's movement numbers and reads every record by registry id and
/// key), and a joined player is shown names from his own copy.
fn swbf2_without_presentation(path: &str, value: &Value) -> Value {
    if path == SWBF2_COMMON {
        return without_keys(value, &SWBF2_COMMON_PRESENTATION, false);
    }
    if path.starts_with("/sides/") && (path.ends_with("/units.json") || path.ends_with("/weapons.json")) {
        return without_keys(value, &["displayName"], true);
    }
    value.clone()
}

/// `value` without the object keys `keys`: at its top level, or at every
/// level when `deep`.
fn without_keys(value: &Value, keys: &[&str], deep: bool) -> Value {
    match value {
        Value::Object(object) => Value::Object(Rc::new(bfe_content::value::Object::from_written(
            object
                .entries()
                .filter(|(key, _)| !keys.contains(key))
                .map(|(key, v)| (Rc::from(key), if deep { without_keys(v, keys, true) } else { v.clone() }))
                .collect(),
        ))),
        Value::Array(items) if deep => Value::Array(Rc::new(items.iter().map(|v| without_keys(v, keys, true)).collect())),
        other => other.clone(),
    }
}

pub fn manifest_for_family(
    files: &dyn Files,
    family: GameFamily,
    query: &str,
) -> Result<Vec<(String, Option<String>)>, String> {
    if family == GameFamily::Swbf1 {
        return manifest(files, query);
    }
    let q = Query::parse(query);
    let map = if q.get("map").is_empty() {
        "tat2"
    } else {
        q.get("map")
    };
    if !valid_name(map) {
        return Err("invalid content selection".into());
    }
    let world_path = format!("/maps/{map}/map.json");
    let raw = files.read(&world_path).ok_or("missing map content")?;
    let world = parsed(&raw)?;
    if world.as_object().is_none() {
        return Err("invalid map content".into());
    }
    let mission_name = pick_swbf2_mission_strict(&world, &world_path, None, Some(&q))?;
    let mission_rec = mission_name
        .as_deref()
        .and_then(|m| world.get("missions").and_then(|ms| ms.get(m)));

    let mut paths: BTreeSet<String> = BTreeSet::new();
    let mut raw_paths = BTreeSet::new();
    paths.insert("/common/common.json".into());
    paths.insert("/common/anim_banks.json".into());
    paths.insert("/common/anim_banks.bin".into());

    // Prepared mission scripts (shared mechanism with `fingerprint/scripts.rs`).
    paths.extend(scripts::paths(&world, map)?);

    // Base map gameplay data, collision, masks, classes, planning, and vehicles.
    for name in [
        "collision.bin",
        "collision_index.bin",
        "collision_poly.bin",
        "collision_mask.bin",
        "terrain_collision.bin",
        "terrain_collision_index.bin",
        "props.json",
        "props.bin",
        "props_anims.bin",
        "props_collision.bin",
        "props_collision_index.bin",
        "props_collision_poly.bin",
        "props_collision_mask.bin",
        "classes.json",
        "anim_banks.json",
        "anim_banks.bin",
    ] {
        paths.insert(format!("/maps/{map}/{name}"));
    }
    let vehicles = world
        .get("vehicles")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("vehicles/vehicles.json");
    let vparts = vehicles.split('/').collect::<Vec<_>>();
    if vparts.first() != Some(&"vehicles")
        || vparts.last() != Some(&"vehicles.json")
        || !(vparts.len() == 2 || vparts.len() == 3 && valid_name(vparts[1]))
    {
        return Err("invalid vehicle pack".into());
    }
    paths.insert(format!("/maps/{map}/{vehicles}"));

    let mut active_layers = Vec::new();
    let mut selections = BTreeMap::new();

    // Active layer collision & mask streams.
    if let Some(mlayers) = mission_rec.and_then(|m| m.get("layers")).and_then(Value::as_array) {
        let layers_obj = world.get("layers").and_then(Value::as_object);
        for l in mlayers {
            let wanted = l.as_str().ok_or("invalid mission layer")?;
            let resolved = resolve_swbf2_layer_key(&world, wanted)
                .ok_or_else(|| format!("unknown mission layer '{wanted}'"))?;
            if active_layers.iter().any(|name: &String| name.eq_ignore_ascii_case(&resolved)) { continue; }
            active_layers.push(resolved.clone());
            let declared_coll = layers_obj
                .and_then(|o| o.get(&resolved))
                .and_then(|lv| lv.get("collision"))
                .and_then(Value::as_str);
            let coll_path = if let Some(rel) = declared_coll {
                validate_rel_path(rel, "layer collision")?;
                format!("/maps/{map}/{rel}")
            } else {
                format!("/maps/{map}/layers/{resolved}/collision.bin")
            };
            let stem = coll_path.strip_suffix(".bin").unwrap_or(&coll_path);
            raw_paths.insert(coll_path.clone());
            paths.insert(coll_path.clone());
            paths.insert(format!("{stem}_index.bin"));
            paths.insert(format!("{stem}_poly.bin"));
            paths.insert(format!("{stem}_mask.bin"));
        }
    }

    let planning = bfe_content::map::swbf2_planning_source(&world, mission_rec, &active_layers)?;
    if let Some(file) = planning
        .get("planningGroups")
        .and_then(|p| p.get("data"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        validate_rel_path(file, "planning")?;
        let path = format!("/maps/{map}/{file}");
        raw_paths.insert(path.clone());
        paths.insert(path);
    }

    // Sides, per-side animation banks, combos, classes, and referenced actor definitions.
    let mut sides: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if let Some(sides_map) = mission_rec.and_then(|m| m.get("sides")).and_then(Value::as_object) {
        for (sname, list) in sides_map.entries() {
            if !valid_name(sname) {
                return Err("invalid mission side".into());
            }
            let pkgs = list
                .as_array()
                .ok_or("invalid mission side packages")?
                .iter()
                .map(|v| v.as_str().map(str::to_string).ok_or("invalid mission package"))
                .collect::<Result<Vec<_>, _>>()?;
            sides.insert(sname.to_string(), pkgs);
        }
    }
    if sides.is_empty() {
        let fallback = if q.get("side").is_empty() {
            "rep"
        } else {
            q.get("side")
        };
        if !valid_name(fallback) {
            return Err("invalid content selection".into());
        }
        sides.insert(fallback.to_ascii_lowercase(), Vec::new());
    }
    let mut geometry = geometry::Geometry::default();
    let props_path = format!("/maps/{map}/props.json");
    let props = files.read(&props_path).as_deref().map(parsed).transpose()?;
    if let Some(items) = props.as_ref().and_then(|p| p.get("items")).and_then(Value::as_array) {
        for entry in items {
            if let Some(item) = entry.get("item") { geometry.item(item); }
        }
    }
    let base_placed = props.as_ref().and_then(|p| p.get("instances")).filter(|v| !v.is_null())
        .or_else(|| world.get("placedObjects"));
    let layer_placed = active_layers.iter().filter_map(|name| world.get("layers")?.get(name)?.get("placedObjects"));
    for entries in base_placed.into_iter().chain(layer_placed) {
        for inst in entries.as_array().unwrap_or(&[]) {
            if let Some(weapon) = inst.get("weapon") { geometry.weapon(weapon); }
        }
    }
    let common_meta = files.read("/common/anim_banks.json").as_deref().map(parsed).transpose()?;
    let common_banks: Vec<_> = order::keys(common_meta.as_ref().and_then(|v| v.get("banks")))
        .into_iter().filter(|k| k.starts_with("human_")).map(str::to_string).collect();
    // The play rules of the mods composed as the server's (none without a mod's rules), named
    // for each loaded class they change.
    let play_rules = mission_name.as_deref().map(|name| bfe_content::mod_rules::PlayRules::read(files, name)).unwrap_or_default();
    // A mission-wide override also applies when no side contributes a unit.
    let mut play = bfe_content::mod_rules::play_entries(&play_rules, std::iter::empty());
    let mut side_units = Vec::with_capacity(sides.len());
    for (side, pkgs) in &sides {
        let file = files.read(&format!("/sides/{side}/units.json")).as_deref().map(parsed).transpose()?.unwrap_or(Value::Null);
        side_units.push(bfe_content::battle::Swbf2SideUnits::select(file, pkgs, |_| {}));
    }
    bfe_content::battle::add_swbf2_spawn_classes(&mut side_units, &q);
    for (side, selection) in sides.keys().zip(side_units) {
        for name in [
            "units.json",
            "weapons.json",
            "weapons.bin",
            "combos.json",
            "classes.json",
            "ai.json",
            "anim_banks.json",
            "anim_banks.bin",
        ] {
            paths.insert(format!("/sides/{side}/{name}"));
        }
        raw_paths.insert(format!("/sides/{side}/anim_banks.bin"));
        let units_path = format!("/sides/{side}/units.json");
        let uval = selection.file;
        if let Some(items) = uval.get("items").and_then(Value::as_object) {
            for item in items.values() { geometry.item(item); }
        }
        if let Some(units_obj) = uval.get("units").and_then(Value::as_object) {
            let classes = selection.names;
            let mut units = Vec::with_capacity(classes.len());
            for name in &classes {
                let def = bfe_content::battle::materialize_swbf2_unit(units_obj.get(name).unwrap());
                for weapon in def.get("weapons").and_then(Value::as_array).unwrap_or(&[]) {
                    geometry.weapon(weapon);
                }
                if let Some(actor_rel) = def
                    .get("actor")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    validate_rel_path(actor_rel, "actor")?;
                    let stem = actor_rel.strip_suffix(".json").unwrap_or(actor_rel);
                    paths.insert(format!("/sides/{side}/{stem}.json"));
                    paths.insert(format!("/sides/{side}/{stem}.bin"));
                }
                units.push((name.clone(), def));
            }
            play.extend(bfe_content::mod_rules::play_entries(&play_rules, units.iter().map(|(name, def)| (name.as_str(), def))));
            let bank_path = format!("/sides/{side}/anim_banks.json");
            let banks = files.read(&bank_path).as_deref().map(parsed).transpose()?.unwrap_or(Value::Null);
            selections.insert(units_path, order::units(side, uval.get("items"), &units, &common_banks, &banks)?);
            geometry.units.insert(side.clone(), units);
        }
    }

    let mut side_order = order::keys(mission_rec.and_then(|m| m.get("sides")));
    if side_order.is_empty() { side_order.extend(sides.keys().map(String::as_str)); }
    let mesh_hashes = geometry.hashes(files, &side_order)?;
    let mut result = vec![
        ("family".into(), Some("swbf2".into())),
        (world_path.clone(), Some(if raw_paths.contains(&world_path) {
            digest(&raw)
        } else {
            order::hash(&world, &order::map(&world, mission_rec, &active_layers))?
        })),
        ("mission".into(), mission_name),
    ];
    if !q.get("practiceTarget").is_empty() {
        result.push(("practiceUnit".into(), Some(q.get("unit").to_owned())));
        result.push(("practiceTarget".into(), Some(q.get("practiceTarget").to_owned())));
    }
    paths.remove(&world_path);
    for path in paths {
        let hash = if let Some(bytes) = files.read(&path) {
            if raw_paths.contains(&path) {
                digest(&bytes)
            } else if let Some(hash) = mesh_hashes.get(&path) {
                hash.clone()
            } else if path.ends_with(".json") {
                let value = swbf2_without_presentation(&path, &parsed(&bytes)?);
                let selection = if path.ends_with("/anim_banks.json") && !path.starts_with("/maps/") {
                    Some(order::banks(&value, path.starts_with("/common/")))
                } else if path == props_path {
                    Some(order::props(&value))
                } else {
                    selections.remove(&path)
                };
                match selection {
                    Some(selection) => order::hash(&value, &selection)?,
                    None => digest(&serialize(&value)?),
                }
            } else {
                digest(&bytes)
            }
        } else {
            "missing".into()
        };
        result.push((path, Some(hash)));
    }
    // The options a server chooses for the mods its battle is composed with (each mod's
    // `server` choices in `mod-options.json`): absent from any other root, whose manifest is
    // the one it always was.
    if let Some(chosen) = server_options(files)? {
        result.push(("/mod-options.json".into(), Some(chosen)));
    }
    // The raw server overrides omit defaults and sort by mod id. The effective
    // rules also cover changed defaults and the order of competing layers.
    if let Some(flags) = bfe_content::mod_rules::battle::Rules::read(files, None).changes() {
        result.push(("battle-options".into(), Some(digest(&flags))));
    }
    for (name, value) in play {
        result.push((name, Some(value)));
    }
    result.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
    Ok(result)
}

/// The digest of the server-chosen options of a composed root's mods (`mod-options.json`, each
/// mod's `server` object), none when no mod has one.
fn server_options(files: &dyn Files) -> Result<Option<String>, String> {
    let Some(bytes) = files.read("/mod-options.json") else { return Ok(None) };
    let value = parsed(&bytes)?;
    let mut chosen: Vec<(String, String)> = Vec::new();
    for (id, entry) in bfe_content::mod_rules::battle::server_layers(&value) {
        let Some(server) = entry.get("server").filter(|s| s.as_object().is_some_and(|o| o.entries().next().is_some())) else { continue };
        let mut text = String::new();
        canonical(server, &mut text, 0)?;
        // A player's copy may be installed under another id.
        let id = entry.get("serverId").and_then(Value::as_str).unwrap_or(id);
        chosen.push((id.to_string(), text));
    }
    chosen.sort();
    if chosen.is_empty() {
        return Ok(None);
    }
    let joined: String = chosen.iter().map(|(id, text)| format!("{id}\0{text}\n")).collect();
    Ok(Some(digest(joined.as_bytes())))
}

/// Family-aware gameplay content fingerprint.
///
/// For `GameFamily::Swbf1`, returns the exact same hash as [`hash`].
pub fn hash_for_family(
    files: &dyn Files,
    family: GameFamily,
    query: &str,
) -> Result<String, String> {
    if family == GameFamily::Swbf1 {
        return hash(files, query);
    }
    FAMILY_DIGESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    manifest_hash(&manifest_for_family(files, family, query)?)
}

/// Whether a recording that names the digest `recorded` was made with the data in `files`.
/// Previews up to 502 counted the number of the font reader in a 2005 battle's shared file, where a
/// copy had one, so a 2005 recording may name that digest too, whether or not this copy still holds
/// the number. Everything else must be the same. Only playback asks this: a join compares
/// [`hash_for_family`] alone.
pub fn plays_recorded(files: &dyn Files, family: GameFamily, query: &str, recorded: &str) -> Result<bool, String> {
    if family == GameFamily::Swbf1 {
        return Ok(hash(files, query)? == recorded);
    }
    let mut manifest = manifest_for_family(files, family, query)?;
    if manifest_hash(&manifest)? == recorded {
        return Ok(true);
    }
    let Some(row) = manifest.iter_mut().find(|(path, _)| path == SWBF2_COMMON) else { return Ok(false) };
    let Some(shared) = files.read(SWBF2_COMMON) else { return Ok(false) };
    let shared = swbf2_without_presentation(SWBF2_COMMON, &parsed(&shared)?);
    let Some(mut shared) = shared.as_object().cloned() else { return Ok(false) };
    shared.set(Rc::from(FONT_READER), Value::Number(1.));
    row.1 = Some(digest(&serialize(&Value::Object(Rc::new(shared)))?));
    Ok(manifest_hash(&manifest)? == recorded)
}

/// The fingerprint of a Battlefront II manifest ([`manifest_for_family`]): what
/// [`hash_for_family`] returns for it.
pub fn manifest_hash(manifest: &[(String, Option<String>)]) -> Result<String, String> {
    let bytes = serde_json::to_vec(manifest).map_err(|e| e.to_string())?;
    Ok(format!("bfe-content-sha256-{}", digest(&bytes)))
}

/// How many Battlefront II content digests this process has begun: a
/// server computes one per battle start, which its tests count.
static FAMILY_DIGESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many digests of files of a mebibyte or more this process has taken for 2004 battles.
static FILE_DIGESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The count of large files digested for 2004 battles in this process, which the server's tests count.
pub fn file_digests() -> usize {
    FILE_DIGESTS.load(Ordering::Relaxed)
}

/// [`hash_for_family`]'s count of Battlefront II digests in this process.
pub fn family_digests() -> usize {
    FAMILY_DIGESTS.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(test)]
mod family_tests {
    use super::*;
    use bfe_content::files::MemFiles;

    const SCRIPT_A: &[u8] = include_bytes!("../../../tests/fixtures/mission-scripts/bobbin.luac");
    const SCRIPT_B: &[u8] = include_bytes!("../../../tests/fixtures/mission-scripts/weft.luac");

    #[test]
    fn swbf1_for_family_matches_released_hash_exactly() {
        let mut files = MemFiles::default();
        files.insert(
            "maps/nab2/map.json",
            br#"{"missions":{"nab2a":{"mission":{"name":"nab2a","sides":["rep"]}}}}"#.to_vec(),
        );
        files.insert("common/common.json", br#"{"a":1}"#.to_vec());
        files.insert("sides/rep/units.json", br#"{"units":{}}"#.to_vec());
        let h_released = hash(&files, "?map=nab2&side=rep").unwrap();
        let h_family = hash_for_family(&files, GameFamily::Swbf1, "?map=nab2&side=rep").unwrap();
        assert_eq!(h_released, h_family);
        assert_eq!(
            manifest(&files, "?map=nab2&side=rep").unwrap(),
            manifest_for_family(&files, GameFamily::Swbf1, "?map=nab2&side=rep").unwrap()
        );
    }

    #[test]
    fn swbf2_named_starter_and_joining_client_hash_the_same_mod_class() {
        let mut files = MemFiles::default();
        files.insert("maps/arena/map.json", br#"{"family":"swbf2","missions":{"xl":{
            "sides":{"blue":["captain"],"mod__blue":["trooper"]}}}}"#.to_vec());
        files.insert("sides/blue/units.json", br#"{"units":{"captain":{"base":"soldier"},
            "trooper":{"base":"soldier","actor":"actors/stock.json"}}}"#.to_vec());
        files.insert("sides/mod__blue/units.json", br#"{"units":{
            "trooper":{"base":"soldier","actor":"actors/mod.json"}}}"#.to_vec());
        let manifest = |suffix: &str| manifest_for_family(&files, GameFamily::Swbf2,
            &format!("?map=arena&mission=xl{suffix}")).unwrap();
        let join = manifest("");
        assert_eq!(manifest("&unit=trooper"), join);
        assert!(join.iter().any(|(path, _)| path == "/sides/mod__blue/actors/mod.json"));
        assert!(!join.iter().any(|(path, _)| path == "/sides/blue/actors/stock.json"));
    }

    #[test]
    fn swbf2_planning_fingerprint_uses_only_the_selected_group_bytes() {
        let mut files = MemFiles::default();
        files.insert("maps/arena/map.json", br#"{
            "family":"swbf2","plan":{},"planningGroups":{"data":"planning.bin"},
            "layers":{"flag":{"plan":{},"planningGroups":{"data":"layers/flag/routes.bin"}}},
            "missions":{"base":{},"capture":{"layers":["flag"]},
                "reverse":{"layers":["flag"],"planningOrder":["flag",null]}}
        }"#.to_vec());
        files.insert("maps/arena/planning.bin", vec![1]);
        files.insert("maps/arena/layers/flag/routes.bin", vec![2]);
        let hash = |files: &MemFiles, mission: &str| {
            hash_for_family(files, GameFamily::Swbf2, &format!("?map=arena&mission={mission}")).unwrap()
        };
        let base = hash(&files, "base");
        let reverse = hash(&files, "reverse");
        let capture = hash(&files, "capture");
        files.insert("maps/arena/layers/flag/routes.bin", vec![3]);
        assert_ne!(hash(&files, "capture"), capture);
        assert_eq!(hash(&files, "base"), base);
        assert_eq!(hash(&files, "reverse"), reverse);
        files.insert("maps/arena/layers/flag/routes.bin", vec![2]);
        files.insert("maps/arena/planning.bin", vec![4]);
        assert_eq!(hash(&files, "capture"), capture);
        assert_ne!(hash(&files, "reverse"), reverse);
    }

    #[test]
    fn swbf2_fingerprint_covers_anim_banks_layers_combos_vehicles_and_scripts() {
        let sha = digest(SCRIPT_A);
        let script_path = format!("scripts/{sha}.luac");
        let manifest_path = "maps/arena/scripts/cw-ass.json";
        let make_files = || {
            let mut files = MemFiles::default();
            files.insert(
                "maps/arena/map.json",
                format!(
                    r#"{{
                        "family": "swbf2",
                        "vehicles": "vehicles/vehicles.json",
                        "missions": {{
                            "arena_c_ass": {{
                                "layers": ["obj"],
                                "sides": {{"blue": ["pilot"]}},
                                "scriptManifest": "{manifest_path}",
                                "scripts": [{{"name": "arena_c_ass", "file": "{script_path}", "length": {}, "sha256": "{sha}"}}]
                            }}
                        }},
                        "layers": {{
                            "obj": {{"collision": "layers/obj/collision.bin"}}
                        }}
                    }}"#,
                    SCRIPT_A.len()
                )
                .into_bytes(),
            );
            files.insert(manifest_path, br#"{"version":1,"family":"swbf2"}"#.to_vec());
            files.insert(&script_path, SCRIPT_A.to_vec());
            files.insert("maps/arena/layers/obj/collision.bin", vec![1, 2, 3, 4]);
            files.insert("maps/arena/props.bin", vec![0, 0, 128, 63, 0, 0, 0, 0]);
            files.insert("maps/arena/vehicles/vehicles.json", br#"{"version":1,"classes":{}}"#.to_vec());
            files.insert("common/common.json", br#"{"family":"swbf2"}"#.to_vec());
            files.insert("common/anim_banks.json", br#"{"fps":30,"banks":{}}"#.to_vec());
            files.insert("common/anim_banks.bin", vec![0; 16]);
            files.insert(
                "sides/blue/units.json",
                br#"{"units":{"pilot":{"actor":"actors/pilot.json"}}}"#.to_vec(),
            );
            files.insert("sides/blue/actors/pilot.json", br#"{"bones":[]}"#.to_vec());
            files.insert("sides/blue/actors/pilot.bin", vec![0, 0, 128, 63, 0, 0, 0, 0]);
            files.insert("sides/blue/weapons.bin", vec![0, 0, 128, 63, 0, 0, 0, 0]);
            files.insert("sides/blue/combos.json", br#"{"machines":{}}"#.to_vec());
            files.insert("sides/blue/ai.json", br#"{"skill":1}"#.to_vec());
            files.insert("sides/blue/anim_banks.json", br#"{"fps":30,"banks":{"b1":{"clips":[]}}}"#.to_vec());
            files.insert("sides/blue/anim_banks.bin", vec![1, 2, 3, 4]);
            files
        };

        let base_files = make_files();
        let q = "?map=arena&mission=arena_c_ass";
        let base_hash = hash_for_family(&base_files, GameFamily::Swbf2, q).unwrap();
        let rows = manifest_for_family(&base_files, GameFamily::Swbf2, q).unwrap();
        assert!(rows.contains(&("family".into(), Some("swbf2".into()))));
        assert!(rows.iter().any(|(p, _)| p == "/maps/arena/props.bin"));
        assert!(rows.iter().any(|(p, _)| p == "/sides/blue/ai.json"));
        assert!(rows.iter().any(|(p, _)| p == "/sides/blue/weapons.bin"));
        assert!(rows.iter().any(|(p, _)| p == "/sides/blue/anim_banks.json"));
        assert!(rows.iter().any(|(p, _)| p == "/sides/blue/actors/pilot.json"));
        assert!(rows.iter().any(|(p, _)| p == "/sides/blue/actors/pilot.bin"));
        assert!(rows.iter().any(|(p, _)| p == "/maps/arena/layers/obj/collision.bin"));
        assert!(rows.iter().any(|(p, _)| p == &format!("/{script_path}")));

        // 1. Canonical JSON formatting invariance (whitespace and key order).
        let mut reformatted = make_files();
        reformatted.insert(
            "sides/blue/anim_banks.json",
            b"{\n  \"banks\" : { \"b1\" : { \"clips\" : [] } },\n  \"fps\" : 30\n}\n".to_vec(),
        );
        assert_eq!(hash_for_family(&reformatted, GameFamily::Swbf2, q).unwrap(), base_hash);

        // 2. Mutating any gameplay file changes the fingerprint.
        for (path, replacement) in [
            ("maps/arena/props.bin", vec![0, 0, 0, 64, 0, 0, 0, 0]),
            ("sides/blue/ai.json", br#"{"skill":2}"#.to_vec()),
            ("sides/blue/anim_banks.json", br#"{"fps":60,"banks":{"b1":{"clips":[]}}}"#.to_vec()),
            ("sides/blue/anim_banks.bin", vec![9, 9, 9, 9]),
            ("sides/blue/combos.json", br#"{"machines":{"x":1}}"#.to_vec()),
            ("sides/blue/actors/pilot.json", br#"{"bones":[{"name":"r"}]}"#.to_vec()),
            ("maps/arena/layers/obj/collision.bin", vec![5, 6, 7, 8]),
            ("maps/arena/vehicles/vehicles.json", br#"{"version":1,"classes":{"v":1}}"#.to_vec()),
            (manifest_path, br#"{"version":2,"family":"swbf2"}"#.to_vec()),
            (script_path.as_str(), SCRIPT_B.to_vec()),
        ] {
            let mut f = make_files();
            f.insert(path, replacement);
            assert_ne!(
                hash_for_family(&f, GameFamily::Swbf2, q).unwrap(),
                base_hash,
                "mutating {path} must change 2005 fingerprint"
            );
        }

        // 3. Removing an optional file (sides/blue/ai.json) hashes it as "missing" and changes the hash.
        let mut without_ai = make_files();
        without_ai.files.remove("sides/blue/ai.json");
        let missing_rows = manifest_for_family(&without_ai, GameFamily::Swbf2, q).unwrap();
        assert!(missing_rows.contains(&("/sides/blue/ai.json".into(), Some("missing".into()))));
        assert_ne!(hash_for_family(&without_ai, GameFamily::Swbf2, q).unwrap(), base_hash);
    }
}

#[cfg(test)]
mod presentation_tests {
    use super::*;
    use bfe_content::files::MemFiles;

    const SCRIPT: &[u8] = include_bytes!("../../../tests/fixtures/mission-scripts/bobbin.luac");
    const QUERY: &str = "?map=arena&mission=arena_c_ass";

    /// An invented 2005 battle whose shared file and sides carry text, a
    /// language, fonts, pictures and names, as a prepared copy's do.
    fn arena() -> MemFiles {
        let sha = digest(SCRIPT);
        let script = format!("scripts/{sha}.luac");
        let mut files = MemFiles::default();
        files.insert("maps/arena/map.json", format!(
            r#"{{"family":"swbf2","missions":{{"arena_c_ass":{{"sides":{{"blue":["pilot"]}},"scriptManifest":"maps/arena/scripts/cw-ass.json",
                "scripts":[{{"name":"arena_c_ass","file":"{script}","length":{},"sha256":"{sha}"}}]}}}}}}"#, SCRIPT.len()).into_bytes());
        files.insert("maps/arena/scripts/cw-ass.json", br#"{"version":1,"family":"swbf2"}"#.to_vec());
        files.insert(&script, SCRIPT.to_vec());
        files.insert("common/common.json", br#"{"family":"swbf2","language":"english","strings":{"0a1b2c3d":"Republic"},
            "fonts":{"small":{"height":12}},"textures":["hud/arrow"],"animBanks":{"human_0":{"clipCount":4}}}"#.to_vec());
        files.insert("sides/blue/units.json", br#"{"units":{"pilot":{"displayName":"Harbour Pilot","health":300,
            "weapons":[{"item":{"class":"blaster"},"displayName":"Signal Lamp"}]}}}"#.to_vec());
        files.insert("sides/blue/weapons.json", br#"{"weapons":{"blaster":{"displayName":"Signal Lamp","damage":20}}}"#.to_vec());
        files
    }

    fn fingerprint(files: &MemFiles) -> String {
        hash_for_family(files, GameFamily::Swbf2, QUERY).unwrap()
    }

    fn with(path: &str, text: &str) -> MemFiles {
        let mut files = arena();
        files.insert(path, text.as_bytes().to_vec());
        files
    }

    // A copy that reads its text in another language (a copy sold in French) prepares the same fingerprint.
    #[test]
    fn a_2005_fingerprint_leaves_out_the_text_a_copy_reads_and_its_language() {
        let french = with("common/common.json", r#"{"family":"swbf2","language":"french","strings":{"0a1b2c3d":"Grue bleue","ffff0000":"Le quai est vide"},
            "fonts":{"small":{"height":12}},"textures":["hud/arrow"],"animBanks":{"human_0":{"clipCount":4}}}"#);
        assert_eq!(fingerprint(&french), fingerprint(&arena()));
    }

    // Other fonts and another picture list (a copy whose letters or art differ) prepare the same fingerprint.
    #[test]
    fn a_2005_fingerprint_leaves_out_the_fonts_and_pictures() {
        let other = with("common/common.json", r#"{"family":"swbf2","language":"english","strings":{"0a1b2c3d":"Republic"},
            "fontCatalogVersion":1,"fonts":{"small":{"height":14},"large":{"height":30}},"textures":["hud/arrow","hud/star"],"animBanks":{"human_0":{"clipCount":4}}}"#);
        assert_eq!(fingerprint(&other), fingerprint(&arena()));
    }

    // A recording made before the font reader's number was left out opens on the same data, whether
    // this copy holds the number or not. A changed class still refuses it, and a join asks for the
    // exact digest.
    #[test]
    fn a_recording_opens_under_the_digest_of_the_build_that_made_it() {
        let marked = r#"{"family":"swbf2","language":"english","strings":{"0a1b2c3d":"Republic"},"fontCatalogVersion":1,
            "fonts":{"small":{"height":12}},"textures":["hud/arrow"],"animBanks":{"human_0":{"clipCount":4}}}"#;
        // What Preview 502 made of the marked copy: the shared file without its four drawn parts only.
        let mut rows = manifest_for_family(&arena(), GameFamily::Swbf2, QUERY).unwrap();
        let shared = br#"{"animBanks":{"human_0":{"clipCount":4}},"family":"swbf2","fontCatalogVersion":1}"#;
        rows.iter_mut().find(|(path, _)| path == "/common/common.json").unwrap().1 = Some(digest(shared));
        let before = manifest_hash(&rows).unwrap();
        let plays = |files: &MemFiles, recorded: &str| plays_recorded(files, GameFamily::Swbf2, QUERY, recorded).unwrap();
        for files in [arena(), with("common/common.json", marked)] {
            let now = fingerprint(&files);
            assert_ne!(now, before, "a join never takes the earlier digest");
            assert!(plays(&files, &before) && plays(&files, &now));
        }
        let changed = with("sides/blue/units.json", r#"{"units":{"pilot":{"health":310,"weapons":[{"item":{"class":"blaster"}}]}}}"#);
        assert!(!plays(&changed, &before) && !plays(&changed, &fingerprint(&arena())));
        let banks = with("common/common.json", &marked.replace("\"clipCount\":4", "\"clipCount\":5"));
        assert!(!plays(&banks, &before));
    }

    // A unit's and a weapon's name, in the sides' units and weapons, are names only.
    #[test]
    fn a_2005_fingerprint_leaves_out_the_names_of_units_and_weapons() {
        let units = with("sides/blue/units.json", r#"{"units":{"pilot":{"displayName":"Pilote du port","health":300,
            "weapons":[{"item":{"class":"blaster"},"displayName":"Lampe bleue"}]}}}"#);
        assert_eq!(fingerprint(&units), fingerprint(&arena()));
        let weapons = with("sides/blue/weapons.json", r#"{"weapons":{"blaster":{"displayName":"Lampe bleue","damage":20}}}"#);
        assert_eq!(fingerprint(&weapons), fingerprint(&arena()));
    }

    // Beside them, what the simulation reads still counts: the shared animation banks, a unit's health, a weapon's
    // damage, and a unit's weapon itself.
    #[test]
    fn a_2005_fingerprint_keeps_what_the_simulation_reads_beside_the_names() {
        let base = fingerprint(&arena());
        for (path, text) in [
            ("common/common.json", r#"{"family":"swbf2","language":"english","strings":{"0a1b2c3d":"Republic"},"fonts":{"small":{"height":12}},
                "textures":["hud/arrow"],"animBanks":{"human_0":{"clipCount":5}}}"#),
            ("sides/blue/units.json", r#"{"units":{"pilot":{"displayName":"Harbour Pilot","health":310,"weapons":[{"item":{"class":"blaster"},"displayName":"Signal Lamp"}]}}}"#),
            ("sides/blue/units.json", r#"{"units":{"pilot":{"displayName":"Harbour Pilot","health":300,"weapons":[{"item":{"class":"rifle"},"displayName":"Signal Lamp"}]}}}"#),
            ("sides/blue/weapons.json", r#"{"weapons":{"blaster":{"displayName":"Signal Lamp","damage":25}}}"#),
        ] {
            assert_ne!(fingerprint(&with(path, text)), base, "{path}: {text}");
        }
    }

    // Optional drawing-only attached set pieces live beside the map under attached/<map>/
    // and never enter the 2005 fingerprint.
    #[test]
    fn a_2005_fingerprint_leaves_out_optional_attached_set_pieces() {
        let base = fingerprint(&arena());
        let mut attached = arena();
        attached.insert(
            "attached/arena/props.json",
            br#"{"family":"swbf2","models":{"jabba":[]},"skeletons":{},"textures":{"skin":"textures/skin.png"},"instances":[{"base":"animatedprop","model":"jabba","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1]}]}"#.to_vec(),
        );
        attached.insert("attached/arena/props.bin", vec![0u8; 96]);
        attached.insert("attached/arena/props_index.bin", vec![0u8; 12]);
        attached.insert("attached/arena/props_attributes.bin", vec![0u8; 24]);
        attached.insert("attached/arena/textures/skin.png", vec![1u8; 32]);
        assert_eq!(fingerprint(&attached), base);
    }

    // The map's haze pack (haze/<map>/) is drawing only and never enters the 2005 fingerprint.
    #[test]
    fn a_2005_fingerprint_leaves_out_the_optional_haze_pack() {
        let base = fingerprint(&arena());
        let mut haze = arena();
        haze.insert(
            "haze/arena/haze.json",
            br#"{"atmosphere":{"fogCloud":{"texture":"fluffy","range":[40,90]},"dust":null},"textures":{"fluffy":"textures/fluffy.png"}}"#.to_vec(),
        );
        haze.insert("haze/arena/textures/fluffy.png", vec![1u8; 32]);
        assert_eq!(fingerprint(&haze), base);
    }

    #[test]
    #[ignore = "requires BFE_SWBF2_PREPARED and BFE_SWBF2_PREPARED_WITH_ATTACHED"]
    fn all_shipped_2005_maps_keep_identical_fingerprints_with_optional_attached_set_pieces() {
        use bfe_content::files::DirFiles;
        let base_dir = std::path::PathBuf::from(std::env::var_os("BFE_SWBF2_PREPARED").expect("BFE_SWBF2_PREPARED"));
        let with_dir = std::path::PathBuf::from(
            std::env::var_os("BFE_SWBF2_PREPARED_WITH_ATTACHED").expect("BFE_SWBF2_PREPARED_WITH_ATTACHED"),
        );
        let base_files = DirFiles::from_resolved_root(&base_dir, GameFamily::Swbf2);
        let with_files = DirFiles::from_resolved_root(&with_dir, GameFamily::Swbf2);
        let mut maps: Vec<String> = std::fs::read_dir(base_dir.join("maps"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        maps.sort();
        assert_eq!(maps.len(), 24, "expected 24 shipped 2005 maps, found {maps:?}");
        let mut checked_missions = 0usize;
        for map in &maps {
            // The tree with the optional drawing-only packs: attached set pieces, haze or both.
            assert!(
                with_dir.join("attached").join(map).join("props.json").is_file()
                    || with_dir.join("haze").join(map).join("haze.json").is_file(),
                "missing attached/{map}/props.json and haze/{map}/haze.json in WITH tree"
            );
            let raw = std::fs::read(base_dir.join("maps").join(map).join("map.json")).unwrap();
            let world = parsed(&raw).unwrap();
            let missions = world.get("missions").and_then(Value::as_object).unwrap();
            let mut mnames: Vec<String> = missions.entries().map(|(k, _)| k.to_owned()).collect();
            mnames.sort();
            assert!(!mnames.is_empty(), "{map} has no missions");
            for mission in mnames {
                let query = format!("map={map}&mission={mission}");
                let fp_base = hash_for_family(&base_files, GameFamily::Swbf2, &query).unwrap();
                let fp_with = hash_for_family(&with_files, GameFamily::Swbf2, &query).unwrap();
                assert_eq!(fp_base, fp_with, "{query}: fingerprint changed with attached/{map}/");
                checked_missions += 1;
            }
        }
        println!("ALL_24_MAPS_FINGERPRINTS_IDENTICAL maps={} missions={checked_missions}", maps.len());
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use bfe_content::files::DirFiles;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(1);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "bfe-fingerprint-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_synthetic_map(root: &Path) {
        fs::create_dir_all(root.join("maps/hot1")).unwrap();
        fs::write(
            root.join("maps/hot1/map.json"),
            br#"{"name":"hot1","mission":{"name":"hot1i","sides":["imp","all"]}}"#,
        )
        .unwrap();
        fs::create_dir_all(root.join("common")).unwrap();
        fs::write(root.join("common/common.json"), br#"{"version":1}"#).unwrap();
        fs::create_dir_all(root.join("sides/imp")).unwrap();
        fs::write(root.join("sides/imp/units.json"), br#"{"classes":{}}"#).unwrap();
        fs::create_dir_all(root.join("sides/all")).unwrap();
        fs::write(root.join("sides/all/units.json"), br#"{"classes":{}}"#).unwrap();
    }

    #[test]
    fn swbf1_fingerprint_matches_pinned_digest_in_the_flat_folder_and_swbf2_resolves_beneath_it() {
        let tmp = TempDir::new("families");
        write_synthetic_map(tmp.path());

        let swbf1_files = DirFiles::new(tmp.path(), GameFamily::Swbf1);
        assert_eq!(swbf1_files.root, tmp.path());
        let swbf1_manifest = manifest(&swbf1_files, "map=hot1&side=imp").unwrap();
        let swbf1_hash = hash(&swbf1_files, "map=hot1&side=imp").unwrap();
        assert!(!swbf1_manifest.iter().any(|(k, _)| k == "family"));

        // Pinned pre-change 2004 digest for this synthetic map tree.
        assert_eq!(
            swbf1_hash,
            "bfe-content-sha256-a6e9f7a362f99653582c909c991f43a89d0e387246c0937406c93f436c2e5270"
        );
        assert_eq!(
            hash_for_family(&swbf1_files, GameFamily::Swbf1, "map=hot1&side=imp").unwrap(),
            swbf1_hash
        );

        // The 2005 game lives beneath the same root, in its own prepared folder.
        let bf2_root = bfe_content::layout::family_dir(tmp.path(), GameFamily::Swbf2);
        write_synthetic_map(&bf2_root);
        let swbf2_files = DirFiles::new(tmp.path(), GameFamily::Swbf2);
        assert_eq!(swbf2_files.root, bf2_root);
        assert_ne!(swbf2_files.root, swbf1_files.root);
    }
}

#[cfg(test)]
mod canonical_tests;
