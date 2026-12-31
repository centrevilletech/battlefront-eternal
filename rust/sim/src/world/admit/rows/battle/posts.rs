//! The command posts as the client constructs them (Post,
//! attachPostAI) and the host-object imports createNativeAI
//! makes before its first call (ai-world-load.js 69-72: the posts, the
//! command posts, the mobile posts, the battle), plus the same import twin
//! for any host object a later owner re-imports from the store. An import
//! is two calls, as the client makes them: the import room sized for the
//! rows, written with the rows and their heap, then sim_import of the kind.
use super::super::super::{dispatch, sequence, AdmitError, Stage};
use super::super::{Call, Calls, Cx};
use crate::gen::*;
use crate::store::{Nullable, NumMap, Ref};
use crate::world::owner::World;
use bfe_content::{js::to_number, value::Value};

fn error(message: impl Into<String>) -> AdmitError { AdmitError::Content { stage: Stage::Ai, message: message.into() } }

/// One kind's import: `sim_import_room(kind, rows, stride, heap)` filled
/// with the rows (each with its slot and generation header) and their heap,
/// then `sim_import(kind, 1)` (a full import). The import call carries the
/// rows for the comparison with the host's; the body reads the room.
pub fn import(world: &mut World, cx: &mut Cx, calls: &mut Calls, stage: Stage, kind: u32, stride: usize, rows: &[Vec<f64>], heap: &[f64]) -> Result<(), AdmitError> {
    let mut words: Vec<f64> = Vec::with_capacity(rows.len() * stride + heap.len());
    for row in rows {
        if row.len() != stride { return Err(AdmitError::Content { stage, message: "an import row is not its kind's stride".into() }); }
        words.extend_from_slice(row);
    }
    words.extend_from_slice(heap);
    let room = Call { args: vec![kind as f64, rows.len() as f64, stride as f64, heap.len() as f64],
        scratch: words.iter().flat_map(|w| w.to_le_bytes()).collect(), ..Default::default() };
    sequence::args(world, &room)?;
    let answer = dispatch::call(world, stage, "sim_import_room", &room)?;
    dispatch::record(cx, stage, "sim_import_room", answer)?;
    calls.push((stage, "sim_import_room", room));
    let mut row = Vec::with_capacity(rows.len() * stride);
    for r in rows { row.extend_from_slice(r); }
    let call = Call { args: vec![kind as f64, 1.0], row, heap: heap.to_vec(), ..Default::default() };
    let answer = dispatch::call(world, stage, "sim_import", &call)?;
    if answer != dispatch::Returned::Scalar(0.0) { return Err(AdmitError::Refused { stage, call: "sim_import".into() }); }
    dispatch::record(cx, stage, "sim_import", answer)?;
    calls.push((stage, "sim_import", call));
    Ok(())
}

/// A row with its slot and generation header, as the host's ref tables
/// number the object (first-use order, generation 1 for a fresh table).
fn row_of(slot: u32, generation: u32, stride: usize, heap: &mut Vec<f64>, put: impl FnOnce(&mut [f64], &mut Vec<f64>)) -> Vec<f64> {
    let mut row = vec![0.0; stride];
    row[0] = slot as f64; row[1] = generation as f64;
    put(&mut row, heap);
    row
}

/// buildRegion as the gen Built record.
fn built(region: &Value) -> Result<Built, AdmitError> {
    Ok(crate::battle::regions::from_content(&bfe_content::regions::build_region(region)))
}

/// The mission's record of a post: the one of its name, an unnamed post's by its position.
fn record_of<'a>(desc: &Value, index: usize, position: [f64; 3], records: &'a [Value]) -> Option<&'a Value> {
    let authored = desc.get("name").and_then(Value::as_str);
    let name = authored.map_or_else(|| format!("#{index}"), str::to_string);
    records.iter().find(|r| r.get("name").and_then(Value::as_str).is_some_and(|n| n.to_lowercase() == name.to_lowercase()))
        .or_else(|| if authored.is_some() { None } else {
            records.iter().find(|r| r.get("name").and_then(Value::as_str).is_none() && r.get("position").and_then(Value::as_array).is_some_and(|p| {
                let d = |i: usize| to_number(p.get(i)) - position[i];
                v8math::hypot3(d(0), d(1), d(2)) < 0.01
            }))
        })
}

/// The ground a post's vehicles are at home in: its `ControlRegion`, which the 2004 mission's record holds and the
/// 2005 map's own post does. None where the map places none; a 2004 post without a record keeps its capture ground.
fn control(desc: &Value, record: Option<&Value>, swbf2: bool) -> Result<Option<Built>, AdmitError> {
    let region = match record {
        _ if swbf2 => desc.get("control"),
        Some(record) => record.get("controlRegion").filter(|r| r.get("present").is_some_and(Value::truthy)),
        None => desc.get("capture"),
    };
    region.filter(|r| r.truthy()).map(built).transpose()
}

/// postAI / attachPostAI: a post's AI record from the mission's record of
/// it, else the map's own facts: the spawn path the map resolved, the yaw
/// of its placement, no ally path (a 2005 post: the ally path and count the map
/// gives it, where a friend's locals spawn).
fn post_ai(desc: &Value, record: Option<&Value>, spawns: Option<&Value>, swbf2: bool) -> PostAi {
    let points_of = |value: Option<&Value>| -> Vec<[f64; 4]> {
        value.and_then(Value::as_array).unwrap_or(&[]).iter().map(|p| { let p = p.as_array().unwrap_or(&[]); std::array::from_fn(|i| to_number(p.get(i))) }).collect()
    };
    match record {
        Some(record) => {
            let path = |value: Option<&Value>| value.filter(|v| v.truthy()).map(|p| SpawnPath { present: p.get("present").is_some_and(Value::truthy), points: points_of(p.get("points")) });
            PostAi { spawn_path: path(record.get("spawnPath")), ally_path: path(record.get("allyPath")),
                ally_count: jsrt::to_int32(to_number(record.get("allyCount"))) as f64, class_spawn_points: jsrt::to_int32(to_number(record.get("classSpawnPoints"))) as f64,
                class_spawn_world: points_of(record.get("classSpawnWorld")), yaw: record.get("yaw").filter(|v| !matches!(v, Value::Null)).map(|v| to_number(Some(v))).unwrap_or(0.0) }
        }
        None => {
            let named = |path: &Value| -> Vec<[f64; 4]> {
                let wanted = path.as_str().unwrap_or("").to_lowercase();
                spawns.and_then(Value::as_object).and_then(|o| o.entries().find(|(k, _)| k.to_lowercase() == wanted)).map(|(_, v)| points_of(Some(v))).unwrap_or_default()
            };
            let spawn_path = desc.get("spawnPath").filter(|v| v.truthy()).map(|path| {
                let mut points = points_of(desc.get("spawnPoints"));
                if points.is_empty() {
                    points = named(path);
                }
                SpawnPath { present: !points.is_empty(), points }
            });
            let (ally_path, ally_count) = match desc.get("allyPath").filter(|v| swbf2 && v.truthy()) {
                Some(path) => {
                    let points = named(path);
                    (Some(SpawnPath { present: !points.is_empty(), points }), jsrt::to_int32(to_number(desc.get("allyCount"))) as f64)
                }
                None => (None, 0.0),
            };
            let yaw = desc.get("matrix").and_then(Value::as_array).map(|m| v8math::atan2(to_number(m.get(8)), to_number(m.get(10)))).unwrap_or(0.0);
            PostAi { spawn_path, ally_path, ally_count, class_spawn_points: 0.0, class_spawn_world: Vec::new(), yaw }
        }
    }
}

/// `new Post(desc, rules, index)` for every map post, with its AI record.
pub fn posts(cx: &mut Cx, interns: &mut Call) -> Result<Vec<Post>, AdmitError> {
    let world = cx.battle.world.clone();
    let descs = world.get("commandPosts").and_then(Value::as_array).map(|d| d.to_vec()).unwrap_or_default();
    let rules = world.get("commandPost").filter(|v| v.truthy()).cloned();
    let (neutralize_time, capture_time) = match &rules { Some(r) => (to_number(r.get("neutralizeTime")), to_number(r.get("captureTime"))), None => (12.0, 10.0) };
    let mission = bfe_content::mission::select_ai_mission(cx.battle.ai_mission.as_ref(), world.get("mission"));
    let records: Vec<Value> = mission.as_ref().and_then(|m| m.get("posts")).and_then(Value::as_array).map(|r| r.to_vec()).unwrap_or_default();
    let mut out = Vec::with_capacity(descs.len());
    for (index, desc) in descs.iter().enumerate() {
        let matrix: [f64; 16] = desc.get("matrix").and_then(Value::as_array).filter(|m| m.len() == 16).map(|m| std::array::from_fn(|i| to_number(m.get(i))))
            .ok_or_else(|| error("a command post has no placement matrix"))?;
        let position = [matrix[12], matrix[13], matrix[14]];
        let name = desc.get("name").filter(|v| v.truthy()).and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("#{index}"));
        let label = desc.get("displayName").filter(|v| v.truthy()).or_else(|| desc.get("label")).filter(|v| !matches!(v, Value::Null)).and_then(Value::as_str).map(str::to_string);
        let kill_region = match desc.get("killRegion") {
            None => Nullable::Undefined,
            Some(Value::Null) => Nullable::Null,
            Some(region) => {
                let kind = match region.get("type").and_then(Value::as_str) { Some("box") => RegionType::Box, Some("cylinder") => RegionType::Cylinder, _ => RegionType::Sphere };
                let list = |v: Option<&Value>| v.and_then(Value::as_array).map(|a| a.iter().map(|x| to_number(Some(x))).collect::<Vec<f64>>());
                Nullable::Value(RegionDesc { r#type: kind, matrix: list(region.get("matrix")), center: list(region.get("center")), size: list(region.get("size")).unwrap_or_default() })
            }
        };
        let swbf2 = cx.battle.family == bfe_family::GameFamily::Swbf2;
        let record = record_of(desc, index, position, &records);
        let ai = post_ai(desc, record, world.get("spawns"), swbf2);
        let (building, radius) = attached_building(cx, &name).unzip();
        let (neutralize_time, capture_time) = if cx.battle.family == bfe_family::GameFamily::Swbf2 {
            (desc.get("neutralizeTime").and_then(Value::as_f64).unwrap_or(neutralize_time),
             desc.get("captureTime").and_then(Value::as_f64).unwrap_or(capture_time))
        } else {
            (neutralize_time, capture_time)
        };
        out.push(Post { name: cx.intern(interns, &name), label: label.map(|l| cx.intern(interns, &l)), team: to_number(desc.get("team")),
            neutralize_time, capture_time, position,
            switch_class_radius: if cx.battle.family == bfe_family::GameFamily::Swbf2 { desc.get("switchClassRadius").and_then(Value::as_f64).unwrap_or(0.0) } else { 0.0 },
            capture: desc.get("capture").filter(|v| v.truthy()).map(built).transpose()?,
            control: control(desc, record, swbf2)?,
            value_bleed: desc.get("valueBleed").filter(|v| !matches!(v, Value::Null)).map(|v| to_number(Some(v))),
            kill_region, neutralize: 0.0, progress: 0.0, toward: 0.0, counts: NumMap::default(), contested: false, building, active: true, radius, ai: Some(ai) });
    }
    Ok(out)
}

/// CommandPosts.attachBuildings: the destructible post's building (a live
/// "commandpost" object naming this post), and the post's radius, the
/// building's sphere (Building.sphere: an unbuilt look's model sphere, else
/// half its model box's diagonal, else 1), where the AI arrives. Destroying
/// the building takes the post out of the battle.
fn attached_building(cx: &Cx, name: &str) -> Option<(crate::store::Ref<crate::gen::Building>, f64)> {
    let data = cx.battle.props.as_ref()?;
    let instances = data.get("instances").and_then(Value::as_array)?;
    let models = data.get("models");
    cx.ids.props.iter().find_map(|bound| {
        let desc = instances.get(bound.source)?;
        if desc.get("base").and_then(Value::as_str) != Some("commandpost") || desc.get("post").and_then(Value::as_str) != Some(name) { return None; }
        let crate::gen::RepairTarget::Building(r) = bound.binding.target else { return None };
        let model = |key: Option<&Value>| key.and_then(Value::as_str).and_then(|n| models?.get(n));
        let unbuilt = model(desc.get("unbuilt").and_then(|u| u.get("model")));
        let look = unbuilt.or_else(|| model(desc.get("model")));
        let sphere = unbuilt.and_then(|m| m.get("sphere")).filter(|v| v.truthy()).and_then(Value::as_array).map(|s| to_number(s.get(3)));
        let boxed = look.and_then(|m| m.get("box")).filter(|v| v.truthy()).and_then(|b| {
            let (lo, hi) = (b.at(0)?, b.at(1)?);
            let d = |i| to_number(hi.at(i)) - to_number(lo.at(i));
            Some(v8math::hypot3(d(0), d(1), d(2)) / 2.0)
        });
        Some((r, sphere.or(boxed).unwrap_or(1.0)))
    })
}

/// createNativeAI's imports before ai_world_begin: the posts, the command
/// posts, the mobile posts (the command vehicles' pads) and the battle, with no roster yet
/// (`world.battle.characters = []`: native Spawning.begin fills it).
pub fn construct(world: &mut World, cx: &mut Cx, calls: &mut Calls) -> Result<(), AdmitError> {
    let mut interns = Call::default();
    let posts = posts(cx, &mut interns)?;
    sequence::args(world, &interns)?;
    let mut heap = Vec::new();
    let rows: Vec<Vec<f64>> = posts.iter().enumerate().map(|(i, post)| row_of(i as u32, 1, Post::IMPORT_STRIDE, &mut heap, |r, h| post.put_import(r, h))).collect();
    import(world, cx, calls, Stage::Ai, u32::from(KIND_POST), Post::IMPORT_STRIDE, &rows, &heap)?;
    let command_posts = CommandPosts { posts: (0..posts.len() as u32).map(|i| Ref::new(i, 1)).collect(), time: 0.0, events: Vec::new() };
    let mut heap = Vec::new();
    let rows = vec![row_of(0, 0, CommandPosts::IMPORT_STRIDE, &mut heap, |r, h| command_posts.put_import(r, h))];
    import(world, cx, calls, Stage::Ai, u32::from(KIND_COMMAND_POSTS), CommandPosts::IMPORT_STRIDE, &rows, &heap)?;
    // posts.attachVehicles: the command vehicles' posts (rows/ai/mobile.rs),
    // their names interned as the bridge writes them.
    let mut interns = Call::default();
    let mobile = super::super::ai::mobile_posts(world, cx, &mut interns)?;
    sequence::args(world, &interns)?;
    let mut heap = Vec::new();
    let rows: Vec<Vec<f64>> = mobile.iter().enumerate().map(|(i, post)| row_of(i as u32, 1, MobilePost::IMPORT_STRIDE, &mut heap, |r, h| post.put_import(r, h))).collect();
    import(world, cx, calls, Stage::Ai, u32::from(KIND_MOBILE_POST), MobilePost::IMPORT_STRIDE, &rows, &heap)?;
    let mobile = MobilePosts { posts: (0..mobile.len() as u32).map(|i| Ref::new(i, 1)).collect() };
    let mut heap = Vec::new();
    let rows = vec![row_of(0, 0, MobilePosts::IMPORT_STRIDE, &mut heap, |r, h| mobile.put_import(r, h))];
    import(world, cx, calls, Stage::Ai, u32::from(KIND_MOBILE_POSTS), MobilePosts::IMPORT_STRIDE, &rows, &heap)?;
    let percent = (cx.battle.family == bfe_family::GameFamily::Swbf1)
        .then_some(cx.options.bots.reinforcement_percent)
        .flatten();
    let battle = super::initial_with_percent(cx.battle, Vec::new(), percent)?;
    let mut heap = Vec::new();
    let rows = vec![row_of(0, 0, Battle::IMPORT_STRIDE, &mut heap, |r, h| battle.put_import(r, h))];
    import(world, cx, calls, Stage::Ai, u32::from(KIND_BATTLE), Battle::IMPORT_STRIDE, &rows, &heap)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_post_s_home_ground_is_its_control_region() {
        let json = |text: &str| bfe_content::json::parse(text).unwrap();
        let box_at = |x: f64| format!(r#""type":"box","matrix":[1,0,0,0,0,1,0,0,0,0,1,0,{x},0,0,1],"size":[5,5,5]"#);
        let desc = json(&format!(r#"{{"name":"cp1","capture":{{{}}},"control":{{{}}}}}"#, box_at(100.0), box_at(200.0)));
        let records = [json(&format!(r#"{{"name":"CP1","controlRegion":{{"name":"r","present":true,{}}}}}"#, box_at(300.0))),
            json(r#"{"name":"cp1","controlRegion":{"name":"r","present":false}}"#), json(r#"{"name":"cp1","controlRegion":null}"#)];
        let home = |record: Option<&Value>, swbf2: bool| control(&desc, record, swbf2).unwrap().map(|region| {
            [100.0, 200.0, 300.0].into_iter().find(|&x| crate::battle::regions::in_region(&region, &three::Vector3::new(x, 0.0, 0.0))).unwrap()
        });
        assert_eq!(home(Some(&records[0]), true), Some(200.0), "a 2005 map's own post names it");
        assert_eq!(home(record_of(&desc, 0, [0.0; 3], &records), false), Some(300.0), "a 2004 mission's record");
        assert_eq!([home(Some(&records[1]), false), home(Some(&records[2]), false)], [None; 2], "a region the mission does not place");
        assert_eq!(home(None, false), Some(100.0), "a 2004 post without a record");
        assert!(control(&json("{}"), None, true).unwrap().is_none());
    }
}
