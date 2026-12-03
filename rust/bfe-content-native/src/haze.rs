//! A 2005 map's haze from its optional drawing-only pack (`haze/<map>/haze.json`): the
//! FogCloud band and the dust, mist and cloud objects placed, in the 2004 world's
//! `atmosphere` form, with the textures they name under the pack's own folder, and the
//! sky's fog by height. The battle's world, which the simulation reads and the
//! fingerprint hashes, stays as prepared; a copy prepared before the pack existed simply
//! draws no haze.
use serde_json::Value;
use std::collections::BTreeMap;

/// What a map's pack holds.
#[derive(Debug, Default)]
pub struct Pack {
    /// The haze in the 2004 world's `atmosphere` form, if the map has any.
    pub atmosphere: Option<Value>,
    /// Its textures: lower-case name to path.
    pub textures: BTreeMap<String, String>,
    /// The sky's fog by height: [clear above this height, full below this one].
    pub fog_height: Option<[f64; 2]>,
}

/// The map's pack, or None when it is absent, damaged or holds nothing. Placed objects of
/// a layer the battle does not load are left out.
pub fn read(read: impl Fn(&str) -> Result<Vec<u8>, String>, map: &str, active_layers: &[String]) -> Option<Pack> {
    let folder = format!("haze/{map}");
    let bytes = read(&format!("{folder}/haze.json")).ok()?;
    let mut record: Value = match serde_json::from_slice(&bytes) {
        Ok(record) => record,
        Err(e) => {
            eprintln!("{folder}/haze.json: {e}");
            return None;
        }
    };
    let fog_height = record["fogHeight"]
        .as_array()
        .and_then(|v| Some([v.first()?.as_f64()?, v.get(1)?.as_f64()?]))
        .filter(|[clear, full]| clear.is_finite() && full.is_finite() && clear > full);
    let mut atmosphere = record.get_mut("atmosphere").map(Value::take).filter(Value::is_object);
    if let Some(haze) = atmosphere.as_mut() {
        if let Some(instances) = haze.pointer_mut("/dust/instances").and_then(Value::as_array_mut) {
            instances.retain(|placed| {
                placed["layer"].as_str().is_none_or(|layer| active_layers.iter().any(|a| a.eq_ignore_ascii_case(layer)))
            });
            if instances.is_empty() {
                haze["dust"] = Value::Null;
            }
        }
    }
    let atmosphere = atmosphere.filter(|haze| !(haze["fogCloud"].is_null() && haze["dust"].is_null()));
    if atmosphere.is_none() && fog_height.is_none() {
        return None;
    }
    let textures = record["textures"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, path)| Some((name.to_lowercase(), format!("{folder}/{}", path.as_str()?))))
        .collect();
    Some(Pack { atmosphere, textures, fog_height })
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
                {"class":"mist","position":[7,8,9],"layer":"ctf"}]}},"fogHeight":[-1.7,-5.0]}"#;
        let read = |path: &str| if path == "haze/dag1/haze.json" { Ok(record.to_vec()) } else { Err("missing".to_string()) };
        let pack = read_pack(read, "dag1", &["Conquest".into()]).unwrap();
        assert_eq!(pack.textures.get("fluffy").map(String::as_str), Some("haze/dag1/textures/fluffy.png"));
        assert_eq!(pack.textures.get("dust").map(String::as_str), Some("haze/dag1/textures/dust.png"));
        let haze = pack.atmosphere.unwrap();
        assert_eq!(haze["dust"]["instances"].as_array().unwrap().len(), 2, "the base world's copy and the battle's own layer's");
        assert_eq!(haze["fogCloud"]["range"][1].as_f64(), Some(90.));
        assert_eq!(pack.fog_height, Some([-1.7, -5.0]));
        assert!(read_pack(read, "kam1", &[]).is_none(), "a copy prepared before the pack");
        let none = |_: &str| Ok(br#"{"atmosphere":null}"#.to_vec());
        assert!(read_pack(none, "dag1", &[]).is_none(), "a map with no haze");
        let torn = |_: &str| Ok(br#"{"atmosphere":"#.to_vec());
        assert!(read_pack(torn, "dag1", &[]).is_none(), "a damaged pack draws no haze");
        let layer_only = br#"{"atmosphere":{"fogCloud":null,"dust":{"classes":{"m":{}},"instances":[{"class":"m","position":[0,0,0],"layer":"ctf"}]}}}"#;
        assert!(read_pack(|_: &str| Ok(layer_only.to_vec()), "dag1", &["conquest".into()]).is_none());
        // Fog by height alone; a range that clears below where it is full is no fog.
        let height_only = |_: &str| Ok(br#"{"atmosphere":null,"fogHeight":[-1.7,-5.0]}"#.to_vec());
        let pack = read_pack(height_only, "dag1", &[]).unwrap();
        assert!(pack.atmosphere.is_none());
        assert_eq!(pack.fog_height, Some([-1.7, -5.0]));
        let upside_down = |_: &str| Ok(br#"{"atmosphere":null,"fogHeight":[-5.0,-1.7]}"#.to_vec());
        assert!(read_pack(upside_down, "dag1", &[]).is_none());
    }
}
