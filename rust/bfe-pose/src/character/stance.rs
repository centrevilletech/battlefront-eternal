//! Character-bound stance and movement action slots. All lookups run at admission.
use super::{array, field, Character};
use bfe_content::{
    clips::{bank_stem, Clips},
    content::Content,
    zero_hash, Value,
};
use std::collections::HashSet;

/// Class clips take precedence over the body's animation binding.
pub fn movement_clips<'a>(
    content: &'a Content,
    unit: &str,
    body: Option<&'a Clips>,
) -> Option<&'a Clips> {
    content
        .unit_clips
        .iter()
        .find(|(name, _)| name == unit)
        .map(|(_, clips)| clips.as_ref())
        .or(body)
}

#[derive(Clone, Copy)]
pub struct BoundClip {
    pub frames: usize,
    crc: u32,
    bank: Option<usize>,
}

impl BoundClip {
    pub fn in_rig(self, c: &Character) -> Option<usize> {
        c.banks
            .iter()
            .enumerate()
            .filter(|(i, _)| self.bank.is_none_or(|b| b == *i))
            .filter_map(|(_, bank)| c.clip(bank, self.crc))
            .find(|&i| c.clips[i].frames == self.frames)
    }
}

pub struct Dive {
    pub form: String,
    pub layers: [Option<BoundClip>; 3],
}

#[derive(Clone, Copy)]
pub enum RollSlot<'a> {
    /// A live movement profile supplies the clip that owns the action window.
    Movement(Option<BoundClip>),
    /// Standalone animation without a movement profile uses its bound stance.
    Equipped(&'a Character, &'a [String]),
}

impl RollSlot<'_> {
    /// Read the same movement slot once for admission by the mover and the display.
    pub fn movement(clips: Option<&Clips>) -> Self {
        Self::Movement(
            clips
                .and_then(|clips| clips.swbf2_slot("diveforward"))
                .map(|clip| BoundClip {
                    crc: zero_hash::crc(&clip.name),
                    frames: clip.frames_f64() as usize,
                    bank: None,
                }),
        )
    }

    pub fn resolve(self, direction: &str) -> Option<Dive> {
        match self {
            Self::Movement(key) => Some(Dive {
                form: "diveforward".into(),
                layers: [Some(key?), None, None],
            }),
            Self::Equipped(c, chain) => {
                for form in [
                    format!("roll{direction}"),
                    format!("roll_{direction}"),
                    format!("dive{direction}"),
                    "diveforward".into(),
                ] {
                    let parts = layers(c, chain, &form, false, false);
                    if parts.iter().any(Option::is_some) {
                        return Some(Dive {
                            form,
                            layers: parts.map(|part| {
                                part.map(|id| {
                                    let clip = &c.clips[id];
                                    BoundClip {
                                        crc: clip.crc,
                                        frames: clip.frames,
                                        bank: Some(clip.bank),
                                    }
                                })
                            }),
                        });
                    }
                }
                None
            }
        }
    }
}

/// Stance inheritance is scoped to the packages bound to this character.
pub fn stance_chain(stance: &str, parent: Option<&str>) -> Vec<String> {
    let mut chain = vec![stance.to_ascii_lowercase()];
    if let Some(parent) = parent.filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(stance)) {
        chain.push(parent.to_ascii_lowercase());
    }
    loop {
        let next = match chain.last().unwrap().as_str() {
            "rifle" => break,
            "pistol" | "melee" => "tool",
            _ => "rifle",
        };
        if chain.iter().any(|s| s == next) {
            break;
        }
        chain.push(next.into());
    }
    chain
}

/// The clips of one form for a stance chain: `[base, lower, upper]`. A clip found without any leg channel (a weapon
/// stance's or a droid bank's idle, alert, crouched idle or shot carries only the upper body and the root) is an upper
/// body over the next clip of the same form in the lookup's order (another bank of the stance, then the parent
/// stances) that has legs: `[None, Some(legs), Some(found)]`, which the caller plays as it plays an inherited gait
/// (`legs_inherited`). Without such a clip it stays as found.
pub fn layers(
    c: &Character,
    chain: &[String],
    form: &str,
    reaction: bool,
    gait: bool,
) -> [Option<usize>; 3] {
    layers_from(c, chain, form, reaction, gait, 0)
}

/// Resolve a form beneath an overlay that uses the same name for a different action.
pub fn layers_from(
    c: &Character,
    chain: &[String],
    form: &str,
    reaction: bool,
    gait: bool,
    first_bank: usize,
) -> [Option<usize>; 3] {
    let found = stance_layers(c, chain, form, reaction, gait, first_bank);
    if let [Some(own), None, None] = found {
        if !gait && !c.clips[own].binds_legs(&c.rig) {
            let legs = bases(c, chain, form, reaction)
                .skip_while(|&id| id != own)
                .find(|&id| c.clips[id].binds_legs(&c.rig));
            if let Some(legs) = legs {
                return [None, Some(legs), Some(own)];
            }
        }
    }
    found
}

/// Whether `layers` gave an upper body over another clip's legs (see there).
pub fn legs_inherited(c: &Character, layers: [Option<usize>; 3]) -> bool {
    match layers {
        [None, Some(lower), Some(upper)] => {
            c.clips[lower].binds_legs(&c.rig) && !c.clips[upper].binds_legs(&c.rig)
        }
        _ => false,
    }
}

/// A combo bank already includes the weapon stance in its name. A weapon
/// can also inherit a second such bank through its parent stance.
pub(super) fn combo_banks(def: &Value) -> HashSet<String> {
    let mut banks = HashSet::new();
    for weapon in array(def, "weapons").iter().chain(array(def, "awardWeapons")) {
        for binding in array(weapon, "comboBindings") {
            let bank = bank_stem(field(binding, "bank"));
            if let Some((body, _)) = bank.rsplit_once('_') {
                let parent = field(binding, "mode");
                if !parent.is_empty() {
                    banks.insert(format!("{body}_{}", parent.to_ascii_lowercase()));
                }
                banks.insert(bank);
            }
        }
    }
    banks
}

/// A body bank can supply an unqualified clip for the equipped stance.
/// A combo bank's own clips belong only to its step of the stance chain.
fn roots(c: &Character, bank: &str, stance: &str, depth: usize) -> impl Iterator<Item = String> {
    let prefix = bank_stem(bank);
    let own = if c.combo_banks.contains(&prefix) {
        prefix.rsplit_once('_').is_some_and(|(_, suffix)| suffix == stance)
    } else {
        depth == 0
    };
    std::iter::once(format!("{prefix}_{stance}")).chain(own.then_some(prefix))
}

/// Every whole-body clip of the form in stance and bank order.
fn bases<'a>(
    c: &'a Character,
    chain: &'a [String],
    form: &'a str,
    reaction: bool,
) -> impl Iterator<Item = usize> + 'a {
    chain.iter().enumerate().flat_map(move |(depth, stance)| {
        c.banks.iter().flat_map(move |name| {
            roots(c, name, stance, depth)
                .filter_map(move |root| {
                    let lookup = |suffix: &str| {
                        c.clip(name, zero_hash::crc(&format!("{root}_{form}{suffix}")))
                            .filter(|&id| !reaction || c.clips[id].frames > 1)
                    };
                    lookup("_full").or_else(|| lookup(""))
                })
        })
    })
}

fn stance_layers(
    c: &Character,
    chain: &[String],
    form: &str,
    reaction: bool,
    gait: bool,
    first_bank: usize,
) -> [Option<usize>; 3] {
    let mut result = [None; 3];
    let mut in_place = None;
    for (depth, stance) in chain.iter().enumerate() {
        for name in c.banks.iter().skip(first_bank) {
            for root in roots(c, name, stance, depth) {
                let lookup = |suffix: &str| {
                    c.clip(name, zero_hash::crc(&format!("{root}_{form}{suffix}")))
                        .filter(|&id| !reaction || c.clips[id].frames > 1)
                };
                let base = lookup("_full").or_else(|| lookup(""));
                let lower = lookup("_lower");
                let upper = lookup("_upper");
                if gait {
                    if let Some(stride) = lower.or(base).filter(|&i| c.clips[i].moves_legs(&c.rig))
                    {
                        let layers = if result[2].is_some() {
                            [None, Some(stride), result[2]]
                        } else {
                            [base, lower, upper]
                        };
                        if c.clips[stride].speed > 1e-4 {
                            if layers[0].is_some() || layers[2].is_some() {
                                return layers;
                            }
                            result[1] = result[1].or(Some(stride));
                        } else {
                            // Keep a genuinely moving in-place gait if the whole
                            // chain lacks a measured stride for this form.
                            in_place.get_or_insert(layers);
                        }
                    }
                    result[2] = result[2].or(upper).or(base);
                    if result[1].is_some() && result[2].is_some() {
                        return [None, result[1], result[2]];
                    }
                } else {
                    result = [result[0].or(base), result[1].or(lower), result[2].or(upper)];
                    if result[0].is_some() || (result[1].is_some() && result[2].is_some()) {
                        return result;
                    }
                }
            }
        }
    }
    if result[1].is_some() {
        result
    } else if let Some(mut layers) = in_place {
        if layers[0].is_none() && layers[2].is_none() {
            layers[2] = result[2];
        }
        layers
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::Archive;
    use bfe_content::{actor::build_actor, json};
    use serde_json::json;

    #[test]
    fn movement_and_standalone_rolls_use_their_own_slot() {
        let actor = build_actor(&json::parse(r#"{"bones":[],"parts":[]}"#).unwrap(), &[]).unwrap();
        let child = "chalk_tool_diveforward";
        let fixed = "chalk_rifle_diveforward";
        let descriptor = |name, frames| {
            json!({"crc":zero_hash::crc_hex(name),
            "frames":frames,"offset":0,"flags":0,"tracks":[]})
        };
        let meta = json::parse(
            &json!({"fps":12,"banks":{"chalk":{"clips":[
            descriptor(child,9),descriptor(fixed,6)]}}})
            .to_string(),
        )
        .unwrap();
        let archive = Archive::new(&meta, &[]).unwrap();
        let c = Character::bind(
            "courier",
            &Value::Null,
            &["chalk".into()],
            &actor,
            &archive,
            &archive,
        )
        .unwrap();
        let chain = stance_chain("lantern", Some("pistol"));
        assert_eq!(chain, ["lantern", "pistol", "tool", "rifle"]);
        let pose = RollSlot::Equipped(&c, &chain).resolve("left").unwrap();
        assert_eq!(pose.form, "diveforward");
        let key = pose.layers[0].unwrap();
        assert_eq!(key.frames, 9);
        assert_eq!(key.in_rig(&c), c.named_clip(child));

        let moves = json::parse(
            &json!({"fps":12,"clips":{(fixed):{
            "frames":6,"offset":0,"tracks":[],"travel":[0,0,0]}}})
            .to_string(),
        )
        .unwrap();
        let clips = bfe_content::clips::load_clips(&moves, &Default::default(), None).unwrap();
        let live = RollSlot::movement(Some(&clips))
            .resolve("left")
            .unwrap()
            .layers[0]
            .unwrap();
        assert_eq!(live.frames, 6);
        assert_eq!(live.in_rig(&c), c.named_clip(fixed));
        assert!(RollSlot::movement(None).resolve("forward").is_none());
    }

    #[test]
    fn a_body_overlay_borrows_legs_only_from_the_equipped_stance_or_its_parents() {
        let identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
        let mesh = json::parse(&json!({"bones": [
            {"name": "DummyRoot", "parent": -1, "local": identity},
            {"name": "bone_l_thigh", "parent": 0, "local": identity}
        ], "parts": []}).to_string()).unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let bank = |prefix: &str, bone: &str| json!({"clips": [{
            "crc": zero_hash::crc_hex(&format!("{prefix}_stand_idle")),
            "frames": 1, "flags": 0, "offset": 0, "tracks": [zero_hash::crc_hex(bone)]
        }]});
        let meta = json::parse(&json!({"fps": 10, "banks": {
            "chalk": bank("chalk_rifle", "bone_l_thigh"),
            "chalk_blade": bank("chalk_blade", "bone_l_thigh"),
            "coat": bank("coat", "DummyRoot")
        }}).to_string()).unwrap();
        let bytes: Vec<_> = [0f32, 0., 0., 1., 0., 0., 0.].into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let def = json::parse(r#"{"awardWeapons":[{"comboBindings":[{"bank":"chalk_staff","mode":"blade"}]}]}"#).unwrap();
        let banks = ["chalk".into(), "chalk_blade".into(), "coat".into()];
        let c = Character::bind("guard", &def, &banks, &actor, &archive, &archive).unwrap();
        let upper = c.named_clip("coat_stand_idle").unwrap();
        for (chain, legs) in [
            (stance_chain("rifle", None), "chalk_rifle_stand_idle"),
            (stance_chain("staff", Some("blade")), "chalk_blade_stand_idle"),
        ] {
            let lower = c.named_clip(legs).unwrap();
            assert_eq!(layers(&c, &chain, "stand_idle", false, false), [None, Some(lower), Some(upper)]);
        }
    }

    #[test]
    fn split_bank_lateral_gait_pairs_lower_and_upper_across_banks() {
        let identity = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
        let mesh = json::parse(
            &json!({
                "bones": [
                    {"name": "DummyRoot", "parent": -1, "local": identity},
                    {"name": "bone_l_thigh", "parent": 0, "local": identity},
                    {"name": "bone_r_thigh", "parent": 0, "local": identity},
                    {"name": "bone_a_spine", "parent": 0, "local": identity}
                ],
                "parts": []
            })
            .to_string(),
        )
        .unwrap();
        let actor = build_actor(&mesh, &[]).unwrap();
        let root = zero_hash::crc_hex("DummyRoot");
        let thigh = zero_hash::crc_hex("bone_l_thigh");
        let spine = zero_hash::crc_hex("bone_a_spine");
        let lower_name = "chalk_rifle_stand_walkleft_lower";
        let upper_name = "chalk_rifle_stand_walkleft_upper";
        // Bank chalk_1 (higher priority in reversed bank order) holds _lower;
        // bank chalk_0 (scanned second) holds _upper.
        let meta = json::parse(
            &json!({
                "fps": 10,
                "banks": {
                    "chalk_0": {"clips": [{
                        "crc": zero_hash::crc_hex(upper_name),
                        "frames": 2,
                        "offset": 28,
                        "flags": 0,
                        "tracks": [spine]
                    }]},
                    "chalk_1": {"clips": [{
                        "crc": zero_hash::crc_hex(lower_name),
                        "frames": 2,
                        "offset": 0,
                        "flags": 1,
                        "tracks": [root, thigh]
                    }]}
                }
            })
            .to_string(),
        )
        .unwrap();
        let q = std::f32::consts::FRAC_1_SQRT_2;
        let samples: Vec<f32> = vec![
            // root: moves +0.5 along +X (left)
            0., 0., 0., 1., 0., 0., 0.,
            0., 0., 0., 1., 0.5, 0., 0.,
            // thigh: rotates so moves_legs is true
            0., 0., 0., 1., 0., 0., 0.,
            q, 0., 0., q, 0., 0., 0.,
            // spine: upper pose
            0., q, 0., q, 0., 0., 0.,
            0., q, 0., q, 0., 0., 0.,
        ];
        let bytes: Vec<u8> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
        let archive = Archive::new(&meta, &bytes).unwrap();
        let c = Character::bind(
            "strafer",
            &Value::Null,
            &["chalk_0".into(), "chalk_1".into()],
            &actor,
            &archive,
            &archive,
        )
        .unwrap();
        let chain = stance_chain("rifle", None);
        let resolved = layers(&c, &chain, "stand_walkleft", false, true);
        assert_eq!(resolved, [None, c.named_clip(lower_name), c.named_clip(upper_name)]);
    }
}
