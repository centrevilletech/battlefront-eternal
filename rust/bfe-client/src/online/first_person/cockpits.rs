//! The 2004 game's cockpits and gun sights (common/cockpits/, tools/zero_cockpits.py), for the seats of this
//! battle's vehicles and turrets. Content without them, or one that cannot be read, plays as before: a hull
//! with no crew showing is hidden from its own eye.
use super::super::{
    models::Model,
    seat_cockpit::{self, canonical, Cockpits, Fit, Seat},
};
use crate::render_bridge::Bridge;
use bfe_content::Value;
use bfe_content_native::BattleContent;
use bfe_render::instances as draw;
use std::collections::BTreeMap;

pub const FILE: &str = "common/cockpits/cockpits.json";
const FOLDER: &str = "common/cockpits";

/// The seats of this battle by the view each names.
fn requests(content: &BattleContent, list: &Value) -> Result<BTreeMap<String, Vec<(Seat, Fit)>>, String> {
    let defs = content.defs()?;
    let hash = |name: &str| audio_control::swbf2::zero_hash(name);
    let fit = |class: &str, source: &str| Fit {
        tension: list.get("tension").and_then(|rows| rows.get(&class.to_ascii_lowercase())).and_then(|row| row.get(source))
            .and_then(Value::as_f64).unwrap_or(0.),
        ..Default::default()
    };
    let mut found = BTreeMap::<String, Vec<(Seat, Fit)>>::new();
    for class in &defs.vehicles {
        let name = defs.names.text(class.name);
        for (seat, record) in class.record.get("seats").and_then(Value::as_array).unwrap_or_default().iter().enumerate() {
            if let Some(source) = record.get("settings").and_then(|s| s.get("FirstPerson")).and_then(Value::as_str) {
                let source = canonical(source);
                let fit = fit(name, &source);
                found.entry(source).or_default().push(((hash(name), seat), fit));
            }
        }
    }
    let mut placed = std::collections::BTreeSet::new();
    for class in defs.props.iter().filter_map(|prop| prop.class) {
        let name = defs.names.text(class);
        if !placed.insert(name) { continue; }
        if let Some(source) = list.get("turrets").and_then(|t| t.get(&name.to_ascii_lowercase())).and_then(Value::as_str) {
            found.entry(source.to_string()).or_default().push(((hash(name), 0), fit(name, source)));
        }
    }
    Ok(found)
}

/// The battle's views, their parts put among the battle's models (by the model's name there).
pub(super) fn prepare(content: &mut BattleContent) -> Cockpits<String> {
    let Ok(bytes) = content.textures.read(FILE) else { return Cockpits::default() };
    read(content, &bytes).unwrap_or_else(|error| {
        eprintln!("cockpits: {error}");
        Cockpits::default()
    })
}

fn read(content: &mut BattleContent, bytes: &[u8]) -> Result<Cockpits<String>, String> {
    let list = bfe_content::json::parse_bytes(bytes).map_err(|e| e.to_string())?;
    let vertices = bfe_content_native::geometry::floats(&content.textures.read(&format!("{FOLDER}/cockpits.bin"))?)?;
    let indices = bfe_content_native::geometry::words(&content.textures.read(&format!("{FOLDER}/cockpits_index.bin"))?)?;
    let mut cockpits = Cockpits::default();
    for (source, seats) in requests(content, &list)? {
        // The copy lacks some (the K-wing's archive is empty): the seat keeps the plain view.
        let Some(parts) = list.get("models").and_then(|m| m.get(&source)).cloned() else { continue };
        let name = source.replace(['/', ';'], "-");
        let records = Value::Object(std::rc::Rc::new(bfe_content::Object::from_written(vec![(std::rc::Rc::from(&*name), parts)])));
        let pack = bfe_content::models::model_pack(Some(&records), &vertices, &indices)?;
        let texture = |name: &str| {
            list.get("textures").and_then(|t| t.get(&name.to_ascii_lowercase())).and_then(Value::as_str).map(|path| format!("{FOLDER}/{path}"))
        };
        let from = content.models.len();
        bfe_content_native::loader::append_pack_for_family(
            content.family, &mut content.models, &pack, &format!("{FOLDER}/"), &texture, &mut content.textures,
        )?;
        // A source with nothing to draw keeps the plain view too, rather than hide the hull behind nothing.
        if content.models.len() == from { continue; }
        let points: Vec<_> = content.models[from..].iter().flat_map(|mesh| seat_cockpit::points(&mesh.geometry)).collect();
        cockpits.bind(&seats, &points, format!("{FOLDER}/{name}"));
    }
    Ok(cockpits)
}

async fn admit(
    prepared: Cockpits<String>, content: &BattleContent, bridge: &mut Bridge, textures: &[u32],
) -> Result<Cockpits<Vec<Model>>, String> {
    let mut models = Vec::with_capacity(prepared.models.len());
    for name in &prepared.models {
        if crate::loading_work::checkpoint().await {
            bridge.r.core.state.reset();
        }
        let mut parts = Vec::new();
        for (index, _) in content.models.iter().enumerate().filter(|(_, mesh)| mesh.name.rsplit_once('/').is_some_and(|(model, _)| model == name)) {
            let mut part = Model::part(content, bridge, textures, index)?;
            for (at, row) in part.rows.iter_mut().enumerate() {
                // The view is around the camera: always in sight.
                row[draw::REC_SPHERE + 3] = 8.;
                row[draw::REC_RECEIVE_SHADOW] = 0.;
                // The view's own identity, as the 2005 views have: it moves with the camera, not through the world.
                row[draw::REC_MOTION_ID] = 8_589_934_592.;
                row[draw::REC_MOTION_PART] = (parts.len() * 64 + at) as f64;
            }
            parts.push(part);
        }
        models.push(parts);
    }
    Ok(prepared.with_models(models))
}

/// A view that cannot be drawn never stops the battle: its seats keep the plain one.
pub(super) async fn admit_or_none(
    prepared: Cockpits<String>, content: &BattleContent, bridge: &mut Bridge, textures: &[u32],
) -> Cockpits<Vec<Model>> {
    admit(prepared, content, bridge, textures).await.unwrap_or_else(|error| {
        eprintln!("cockpits: {error}");
        Cockpits::default()
    })
}

/// Draws the seat's view; the records and bones written.
pub(super) fn append(cockpits: &Cockpits<Vec<Model>>, bridge: &mut Bridge, look: [f64; 4]) -> Option<(usize, usize)> {
    let parts = cockpits.current()?;
    seat_cockpit::begin_parts(bridge);
    let (mut records, mut bones, mut blended) = (0, 0, 0);
    for part in parts {
        let from = records;
        (records, bones) = part.append_look(bridge, &cockpits.world.elements, records, bones, Some(look));
        for record in from..records {
            let kind = bridge.r.core.input[draw::IN_RECORDS + record * draw::REC_STRIDE + draw::REC_KIND];
            if kind == draw::KIND_BLENDED || kind == draw::KIND_BLENDED_RIGID {
                seat_cockpit::blended_part(bridge, blended);
                blended += 1;
            }
        }
    }
    Some((records, bones))
}
