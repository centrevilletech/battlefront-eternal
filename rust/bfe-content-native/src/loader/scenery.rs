//! Drawing-only mission scenery in a prepared 2005 world.

use super::{append_pack_swbf2, authored_json, table, Library, Mesh};
use serde_json::{json, Value};

pub(super) fn active_foliage(metadata: &mut Value, layers: &[String]) {
    if let Some(rows) = metadata.pointer_mut("/foliage/instances").and_then(Value::as_array_mut) {
        rows.retain(|row| {
            row["layer"].as_str().is_none_or(|key| layers.iter().any(|l| l.eq_ignore_ascii_case(key)))
        });
    }
}

/// Preserve the sky's own texture namespace and keep it outside the placed
/// prop range. Older maps have no pack. An empty replacement overrides a
/// stock pack, even when its old buffers are still present in the overlay.
pub(super) fn sky(
    textures: &mut Library,
    map_path: &str,
    mission: &str,
    models: &mut Vec<Mesh>,
) -> Result<Option<Value>, String> {
    let dir = format!("{map_path}/sky");
    let path = textures.path(&format!("{dir}/flyers.json"))?;
    if !path.exists() {
        return Ok(None);
    }
    let bytes = bfe_content::files::read_file(&path, 32 * 1024 * 1024).map_err(|e| e.to_string())?;
    let source = bfe_content::json::parse_bytes(&bytes).map_err(|e| e.to_string())?;
    let data = authored_json(&source);
    let Some(selected) = data["missions"][mission].as_array().filter(|rows| !rows.is_empty()) else {
        return Ok(None);
    };
    let vertices = crate::geometry::floats(&textures.read(&format!("{dir}/flyers.bin"))?)?;
    let indices = crate::geometry::words(&textures.read(&format!("{dir}/flyers_index.bin"))?)?;
    let pack = bfe_content::models::model_pack_swbf2(source.get("models"), &vertices, &indices, &dir)?;
    let mut active = bfe_content::models::ModelMap::default();
    let mut remaining = bfe_render::far::FAR_INPUT_LEN - bfe_render::far::FAR_SLOTS;
    for index in selected {
        let i = index.as_f64()
            .filter(|i| *i >= 0.0 && i.fract() == 0.0)
            .ok_or("invalid sky index")?;
        let flyer = &data["flyers"][i as usize];
        let name = flyer["model"].as_str().ok_or("missing sky model")?;
        let parts = pack.get(name).ok_or("unknown sky model")?;
        let count = flyer["count"].as_f64()
            .filter(|n| *n > 0.0 && n.fract() == 0.0)
            .ok_or("invalid sky count")?;
        // SkyHost reserves two ranges per part (solid and fading), with
        // a matrix and a four-component appearance per ship in each.
        if parts.is_empty() || count > (remaining / 40) as f64 {
            return Err("sky draw capacity".into());
        }
        let words = 17 + bfe_render::actor_layout::flyer::LEN + 20 * count as usize;
        remaining = remaining.checked_sub(2 * words * parts.len()).ok_or("sky draw capacity")?;
        active.set(name, parts.clone());
    }
    let paths = table(&dir, source.get("textures"));
    let mut meshes = Vec::new();
    append_pack_swbf2(
        &mut meshes, &active, "sky/", &|key| paths.get(&key.to_lowercase()).cloned(), textures,
    )?;
    models.extend(meshes);
    // Both looks use exactly this mission's admitted classes. Do not pass
    // through a second, unvalidated list or the model and texture tables.
    Ok(Some(json!({"flyers": data["flyers"], "missions": {(mission): selected}})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn foliage_keeps_base_and_selected_hardpoints() {
        let mut map = json!({"foliage":{"instances":[{"class":"a"},{"layer":"HUNT"},{"layer":"ctf"}]}});
        active_foliage(&mut map, &["hunt".into()]);
        assert_eq!(map["foliage"]["instances"], json!([{"class":"a"},{"layer":"HUNT"}]));
    }

    #[test]
    fn only_requested_sky_models_enter_the_draw_pack() {
        let root = std::env::temp_dir().join(format!("bfe-sky-{}-{:?}", std::process::id(), std::thread::current().id()));
        let dir = root.join("maps/port/sky");
        fs::create_dir_all(&dir).unwrap();
        let part = json!({"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3,"flags":1});
        let mut data = json!({
            "flyers":[{"model":"car","count":35},{"model":"car","count":15},{"model":"ship","count":1}],
            "missions":{"one":[0,1],"two":[2]}, "enhanced":{"one":[2]},
            "models":{"car":[part],"ship":[part]}
        });
        let mut library = Library::new(&root, false, 4096, 0).unwrap();
        let mut models = Vec::new();
        let read = |library: &mut Library, models: &mut Vec<Mesh>| sky(library, "maps/port", "one", models);
        assert!(read(&mut library, &mut models).unwrap().is_none());
        fs::write(dir.join("flyers.json"), data.to_string()).unwrap();
        assert!(read(&mut library, &mut models).is_err());
        fs::write(dir.join("flyers.bin"), [0; 96]).unwrap();
        fs::write(dir.join("flyers_index.bin"), [0u32, 1, 2].map(u32::to_le_bytes).as_flattened()).unwrap();
        let sky = read(&mut library, &mut models).unwrap().unwrap();
        assert_eq!(sky["missions"]["one"].as_array().unwrap().len(), 2);
        assert!(sky["missions"]["two"].is_null() && sky["enhanced"].is_null());
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].name, "sky/car/0");
        data["flyers"][0]["count"] = json!(1000000000);
        fs::write(dir.join("flyers.json"), data.to_string()).unwrap();
        assert!(read(&mut library, &mut models).is_err());
        assert_eq!(models.len(), 1);
        fs::write(dir.join("flyers.json"), r#"{"missions":{},"flyers":[]}"#).unwrap();
        assert!(read(&mut library, &mut models).unwrap().is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
