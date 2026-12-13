//! A 2005 mod's look: the post effects its Shader Patch settings name, as
//! preparation wrote them (`common/post-effects.json`,
//! tools/zero_post_effects.py), turned into the post chain's facts
//! (bfe-render post_chain.rs look_steps, shaders/post-hud/look-*.frag).
mod occlusion;
pub(crate) use occlusion::Occlusion;
use base64::{engine::general_purpose::STANDARD, Engine};
use bfe_render::post_chain::layout::facts as F;
use serde_json::Value;

/// The grading table's side: SIDE cubed texels, RGBA, sRGB-encoded, red fastest.
pub const TABLE_SIDE: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// The settings' name, for the log.
    pub from: String,
    /// The mod the look comes from (empty when the file does not say), for the log.
    pub mod_name: String,
    /// What the look names that is not drawn, for the log.
    pub not_drawn: Vec<String>,
    /// The game's own bloom stays beside the look's (the look's settings turn it off).
    pub game_bloom: bool,
    /// The map's soft focus stays (the look turns it off under its blended bloom).
    pub scene_blur: bool,
    pub bloom: Option<Bloom>,
    pub(crate) occlusion: Option<Occlusion>,
    pub exposure: f64,
    /// The grading table's texels (taken when it is made a texture).
    pub table: Vec<u8>,
    /// Where the vignette starts and where it is black (distance from the centre).
    pub vignette: Option<[f64; 2]>,
    /// Contrast adaptive sharpening's sharpness, 0 to 1.
    pub sharpen: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bloom {
    /// The blended bloom's share of the frame.
    pub blend: f64,
    /// The thresholded bloom's threshold (it is then added); none: the blended bloom.
    pub threshold: Option<f64>,
    /// The bloom's colour and intensity.
    pub scale: [f64; 3],
    /// Each level's own colour and intensity, the first (largest) level first.
    pub levels: [[f64; 3]; 5],
}

fn number(v: &Value) -> Option<f64> { v.as_f64().filter(|x| x.is_finite()) }
fn vec3(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array().filter(|a| a.len() == 3)?;
    Some([number(&a[0])?, number(&a[1])?, number(&a[2])?])
}

impl Look {
    /// The look of a prepared file. None when it cannot be read whole: the
    /// battle is then drawn as the game draws it.
    pub fn read(json: &Value) -> Option<Look> {
        let grading = &json["grading"];
        let table = STANDARD.decode(grading["lut"].as_str()?).ok()?;
        if grading["size"].as_f64() != Some(TABLE_SIDE as f64) || table.len() != TABLE_SIDE * TABLE_SIDE * TABLE_SIDE * 4 {
            return None;
        }
        let bloom = &json["bloom"];
        let bloom = if bloom.is_null() {
            None
        } else {
            let levels = bloom["levels"].as_array().filter(|a| a.len() == 5)?;
            Some(Bloom {
                blend: number(&bloom["blend"])?,
                threshold: if bloom["threshold"].is_null() { None } else { Some(number(&bloom["threshold"])?.max(0.)) },
                scale: vec3(&bloom["scale"])?,
                levels: [vec3(&levels[0])?, vec3(&levels[1])?, vec3(&levels[2])?, vec3(&levels[3])?, vec3(&levels[4])?],
            })
        };
        let vignette = &json["vignette"];
        let vignette = if vignette.is_null() { None } else { Some([number(&vignette["start"])?, number(&vignette["end"])?]) };
        let sharpen = &json["sharpen"];
        let sharpen = if sharpen.is_null() { None } else { Some(number(&sharpen["sharpness"])?.clamp(0., 1.)) };
        Some(Look {
            from: json["from"].as_str().unwrap_or("").to_string(),
            mod_name: json["mod"].as_str().unwrap_or("").to_string(),
            not_drawn: json["notDrawn"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            game_bloom: json["gameBloom"].as_bool().unwrap_or(false),
            scene_blur: json["sceneBlur"].as_bool().unwrap_or(true),
            bloom,
            occlusion: Occlusion::read(&json["ssao"]),
            exposure: number(&grading["exposure"])?,
            table,
            vignette,
            sharpen,
        })
    }

    /// The look's facts in the post chain's input, its grading table being texture `table`.
    pub fn facts(&self, f: &mut [f64], table: u32) {
        f[F::LOOK] = 1.;
        f[F::LOOK_BLOOM] = self.bloom.is_some() as u8 as f64;
        if let Some(b) = &self.bloom {
            f[F::LOOK_THRESHOLD] = b.threshold.unwrap_or(-1.);
            f[F::LOOK_BLEND] = b.blend;
            // The combine reads the largest level at its own scale and the
            // bloom's; the thresholded bloom is added at the bloom's scale again.
            let again = if b.threshold.is_some() { b.scale } else { [1.; 3] };
            for k in 0..3 {
                f[F::LOOK_SCALE + k] = b.levels[0][k] * b.scale[k] * again[k];
            }
            for (i, level) in b.levels[1..].iter().enumerate() {
                f[F::LOOK_LEVELS + 3 * i..][..3].copy_from_slice(level);
            }
        }
        f[F::LOOK_EXPOSURE] = self.exposure;
        f[F::LOOK_TABLE] = table as f64;
        f[F::LOOK_VIGNETTE..F::LOOK_VIGNETTE + 2].copy_from_slice(&self.vignette.unwrap_or([0.; 2]));
        f[F::LOOK_SHARPEN] = self.sharpen.unwrap_or(-1.);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn table() -> String { STANDARD.encode(vec![7u8; TABLE_SIDE * TABLE_SIDE * TABLE_SIDE * 4]) }
    fn sample() -> Value {
        json!({
            "version": 1, "from": "invented.spfx", "mod": "Invented Mod", "gameBloom": false, "sceneBlur": false,
            "bloom": {"blend": 0.1, "threshold": null, "scale": [1.0, 0.5, 2.0],
                      "levels": [[2.0, 2.0, 2.0], [1.0, 1.1, 1.2], [2.0, 2.1, 2.2], [3.0, 3.1, 3.2], [4.0, 4.1, 4.2]]},
            "grading": {"exposure": 1.5, "size": 32, "lut": table()},
            "vignette": {"start": 0.4, "end": 1.2}, "sharpen": {"sharpness": 0.7},
            "ssao": null, "filmGrain": null, "depthOfField": null, "notDrawn": ["film grain"]
        })
    }

    #[test]
    fn a_prepared_look_reads_whole_and_writes_its_facts() {
        let look = Look::read(&sample()).unwrap();
        assert_eq!((look.from.as_str(), look.mod_name.as_str(), look.game_bloom, look.scene_blur), ("invented.spfx", "Invented Mod", false, false));
        assert_eq!(look.not_drawn, ["film grain"]);
        assert_eq!(look.table.len(), 32 * 32 * 32 * 4);
        let mut f = vec![0.; F::LEN];
        look.facts(&mut f, 42);
        assert_eq!((f[F::LOOK], f[F::LOOK_BLOOM], f[F::LOOK_THRESHOLD], f[F::LOOK_BLEND]), (1., 1., -1., 0.1));
        // The largest level's scale times the bloom's, once for the blended bloom.
        assert_eq!(f[F::LOOK_SCALE..F::LOOK_SCALE + 3], [2., 1., 4.]);
        assert_eq!(f[F::LOOK_LEVELS..F::LOOK_LEVELS + 12], [1., 1.1, 1.2, 2., 2.1, 2.2, 3., 3.1, 3.2, 4., 4.1, 4.2]);
        assert_eq!((f[F::LOOK_EXPOSURE], f[F::LOOK_TABLE], f[F::LOOK_SHARPEN]), (1.5, 42., 0.7));
        assert_eq!(f[F::LOOK_VIGNETTE..F::LOOK_VIGNETTE + 2], [0.4, 1.2]);
    }

    #[test]
    fn the_thresholded_bloom_is_added_at_the_blooms_scale_twice() {
        let mut json = sample();
        json["bloom"]["threshold"] = json!(-0.5);
        let look = Look::read(&json).unwrap();
        assert_eq!(look.bloom.as_ref().unwrap().threshold, Some(0.));
        let mut f = vec![0.; F::LEN];
        look.facts(&mut f, 1);
        assert_eq!(f[F::LOOK_THRESHOLD], 0.);
        assert_eq!(f[F::LOOK_SCALE..F::LOOK_SCALE + 3], [2., 0.5, 8.]);
    }

    #[test]
    fn effects_the_settings_leave_off_are_off_in_the_facts() {
        let mut json = sample();
        for key in ["bloom", "vignette", "sharpen"] {
            json[key] = Value::Null;
        }
        json.as_object_mut().unwrap().remove("sceneBlur");
        let look = Look::read(&json).unwrap();
        assert!(look.scene_blur && look.bloom.is_none() && look.vignette.is_none() && look.sharpen.is_none());
        let mut f = vec![0.; F::LEN];
        look.facts(&mut f, 1);
        assert_eq!((f[F::LOOK_BLOOM], f[F::LOOK_SHARPEN]), (0., -1.));
        assert_eq!(f[F::LOOK_VIGNETTE..F::LOOK_VIGNETTE + 2], [0., 0.]);
    }

    #[test]
    fn a_look_that_cannot_be_read_whole_is_none() {
        let broken: [fn(&mut Value); 5] = [
            |j| j["grading"]["lut"] = json!(STANDARD.encode([1u8, 2, 3])),
            |j| j["grading"]["size"] = json!(16),
            |j| j["grading"]["exposure"] = json!("bright"),
            |j| j["bloom"]["levels"] = json!([[1.0, 1.0, 1.0]]),
            |j| j["vignette"] = json!({"start": 0.4}),
        ];
        for (i, breaks) in broken.iter().enumerate() {
            let mut json = sample();
            breaks(&mut json);
            assert_eq!(Look::read(&json), None, "case {i}");
        }
    }
}
