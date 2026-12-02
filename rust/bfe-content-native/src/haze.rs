//! A 2005 map's haze from its optional drawing-only pack (`haze/<map>/haze.json`): the
//! FogCloud band and the dust, mist and cloud objects placed, in the 2004 world's
//! `atmosphere` form, with the textures they name under the pack's own folder. The
//! battle's world, which the simulation reads and the fingerprint hashes, stays as
//! prepared; a copy prepared before the pack existed simply draws no haze.
use serde_json::Value;
use std::collections::BTreeMap;

/// The map's haze and its texture table (lower-case name to path), or None when the pack
/// is absent, damaged or the map has none. Placed objects of a layer the battle does not
/// load are left out.
pub fn read(
    read: impl Fn(&str) -> Result<Vec<u8>, String>,
    map: &str,
    active_layers: &[String],
) -> Option<(Value, BTreeMap<String, String>)> {
    let folder = format!("haze/{map}");
    let bytes = read(&format!("{folder}/haze.json")).ok()?;
    let mut record: Value = match serde_json::from_slice(&bytes) {
        Ok(record) => record,
        Err(e) => {
            eprintln!("{folder}/haze.json: {e}");
            return None;
        }
    };
    let mut haze = record.get_mut("atmosphere").map(Value::take).filter(Value::is_object)?;
    if let Some(instances) = haze.pointer_mut("/dust/instances").and_then(Value::as_array_mut) {
        instances.retain(|placed| {
            placed["layer"].as_str().is_none_or(|layer| active_layers.iter().any(|a| a.eq_ignore_ascii_case(layer)))
        });
        if instances.is_empty() {
            haze["dust"] = Value::Null;
        }
    }
    if haze["fogCloud"].is_null() && haze["dust"].is_null() {
        return None;
    }
    let table = record["textures"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, path)| Some((name.to_lowercase(), format!("{folder}/{}", path.as_str()?))))
        .collect();
    Some((haze, table))
}

#[cfg(test)]
mod tests {
    use super::read as read_pack;

    #[test]
    fn a_haze_pack_brings_its_textures_and_keeps_the_battles_layers() {
        let record = br#"{"textures":{"fluffy":"textures/fluffy.png","Dust":"textures/dust.png"},"atmosphere":{
            "fogCloud":{"texture":"fluffy","range":[40,90]},
            "dust":{"classes":{"mist":{"texture":"Dust","count":50}},"instances":[
                {"class":"mist","position":[1,2,3]},{"class":"mist","position":[4,5,6],"layer":"conquest"},
                {"class":"mist","position":[7,8,9],"layer":"ctf"}]}}}"#;
        let read = |path: &str| if path == "haze/dag1/haze.json" { Ok(record.to_vec()) } else { Err("missing".to_string()) };
        let (haze, table) = read_pack(read, "dag1", &["Conquest".into()]).unwrap();
        assert_eq!(table.get("fluffy").map(String::as_str), Some("haze/dag1/textures/fluffy.png"));
        assert_eq!(table.get("dust").map(String::as_str), Some("haze/dag1/textures/dust.png"));
        let placed = haze["dust"]["instances"].as_array().unwrap();
        assert_eq!(placed.len(), 2, "the base world's copy and the battle's own layer's");
        assert_eq!(haze["fogCloud"]["range"][1].as_f64(), Some(90.));
        assert!(read_pack(read, "kam1", &[]).is_none(), "a copy prepared before the pack");
        let none = |_: &str| Ok(br#"{"atmosphere":null}"#.to_vec());
        assert!(read_pack(none, "dag1", &[]).is_none(), "a map with no haze");
        let torn = |_: &str| Ok(br#"{"atmosphere":"#.to_vec());
        assert!(read_pack(torn, "dag1", &[]).is_none(), "a damaged pack draws no haze");
        let layer_only = br#"{"atmosphere":{"fogCloud":null,"dust":{"classes":{"m":{}},"instances":[{"class":"m","position":[0,0,0],"layer":"ctf"}]}}}"#;
        assert!(read_pack(|_: &str| Ok(layer_only.to_vec()), "dag1", &["conquest".into()]).is_none());
    }
}
