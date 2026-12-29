//! The clips a 2004 battle's vehicle seats name for their riders, beyond the soldier's own.
//! Only drawn: the simulation keeps to `common/anims.json`, so play and the content fingerprint
//! are the same with or without these files.
use crate::textures::Library;
use bfe_content::{clips::{Clip, Clips}, zero_hash::crc_hex, Value};
use std::rc::Rc;

pub struct Riders {
    meta: Value,
    floats: Rc<[f32]>,
    /// Name and CRC of each clip a seat wants, in seat order.
    wanted: Vec<(String, String)>,
}

impl Riders {
    /// The clips `vehicles` names that no body has yet. None in data prepared before these files.
    pub fn read(library: &Library, vehicles: Option<&Value>, bodies: &[(String, Rc<Clips>)]) -> Option<Self> {
        let named = wanted(vehicles?, |name| bodies.iter().any(|(_, clips)| clips.get(name).is_some()));
        if named.is_empty() || !library.path("common/riders.json").is_ok_and(|path| path.exists()) {
            return None;
        }
        let read = || -> Result<Self, String> {
            let meta = bfe_content::json::parse_bytes(&library.read("common/riders.json")?).map_err(|e| e.to_string())?;
            let floats: Rc<[f32]> = crate::geometry::floats(&library.read("common/riders.bin")?)?.into();
            Ok(Self::new(meta, floats, named))
        };
        read().map_err(|e| eprintln!("vehicle rider clips: {e}")).ok()
    }

    fn new(meta: Value, floats: Rc<[f32]>, mut wanted: Vec<(String, String)>) -> Self {
        wanted.retain(|(_, crc)| meta.get("clips").and_then(|clips| clips.get(crc)).is_some());
        Self { meta, floats, wanted }
    }

    /// Each wanted clip on one skeleton. Every body gets the same names in the same order.
    pub fn clips(&self, bones: &[String]) -> Vec<Clip> {
        let bank = crate::units::drawing_clips(&self.meta, &self.floats, bones);
        self.wanted
            .iter()
            .filter_map(|(name, crc)| {
                let clip = bank.get(crc)?;
                Some(Clip { name: name.clone(), ..clip.clone() })
            })
            .collect()
    }
}

/// The name (as the hull rig spells it) and CRC of each rider clip the seats of `vehicles` name.
fn wanted(vehicles: &Value, known: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let classes = vehicles.get("classes").and_then(Value::as_object);
    for seat in classes.into_iter().flat_map(|c| c.values()).filter_map(|c| c.get("seats")?.as_array()).flatten() {
        for key in ["Pilot9Pose", "PilotAnimation"] {
            let Some(anim) = seat.get("settings").and_then(|s| s.get(key)).and_then(Value::as_str) else { continue };
            let name = format!("human_{}", anim.to_lowercase());
            if !known(&name) && !out.iter().any(|(n, _)| *n == name) {
                let crc = crc_hex(&name);
                out.push((name, crc));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_rider_files_leave_the_existing_pose_available() {
        for desc in [r#"{"frames":1,"offset":0,"tracks":[0],"travel":[0,0,0]}"#, "{}"] {
            let meta = bfe_content::json::parse(&format!(r#"{{"fps":30,"bones":["root"],"clips":{{"abc":{desc}}}}}"#)).unwrap();
            let riders = Riders::new(meta, Rc::from([]), vec![("human_drive".into(), "abc".into())]);
            assert!(riders.clips(&["root".into()]).is_empty());
        }
    }

    #[test]
    fn a_seat_gets_its_own_clip_on_every_body() {
        let value = |text: &str| bfe_content::json::parse(text).unwrap();
        let vehicles = value(r#"{"classes":{"skiff":{"seats":[
            {"settings":{"PilotAnimation":"DriveSkiff"}},{"settings":{"PilotAnimation":"drive"}},
            {"settings":{"Pilot9Pose":"driveskiff"}},{"settings":{"PilotAnimation":"never_made"}},{}]}}}"#);
        let named = wanted(&vehicles, |name| name == "human_drive");
        assert_eq!(named.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["human_driveskiff", "human_never_made"]);
        let clip = |offset: usize| format!(r#"{{"frames":1,"flags":0,"offset":{offset},"tracks":[1],"travel":[0,0,0]}}"#);
        let meta = value(&format!(r#"{{"fps":30,"bones":["hip","root"],"clips":{{"00000001":{},"{}":{}}}}}"#,
            clip(0), crc_hex("human_driveskiff"), clip(7)));
        let floats: Rc<[f32]> = [0., 0., 0., 1., 0., 0., 0., 0., 0., 0., 1., 0., 0.5, 0.].into();
        let riders = Riders::new(meta, floats, named);
        for (bones, track) in [(["root", "hip"], 0.), (["hip", "root"], 1.)] {
            let clips = riders.clips(&bones.map(String::from));
            assert_eq!(clips.len(), 1);
            assert_eq!((clips[0].name.as_str(), clips[0].tracks[0], clips[0].data()[5]), ("human_driveskiff", track, 0.5));
        }
    }
}
