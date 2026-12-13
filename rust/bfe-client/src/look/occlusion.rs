//! Authored screen-space ambient occlusion and the player's override.
//! Keep this optional effect independent of the look's exposure and LUT.
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Occlusion {
    pub global: bool,
    pub radius: f32,
    pub strength: f32,
    pub power: f32,
    pub detail: f32,
    pub sharpness: f32,
    pub samples: u32,
    pub blur: u32,
}

impl Occlusion {
    pub fn read(value: &Value) -> Option<Self> {
        let value = value.as_object()?;
        let number = |key, min, max| {
            let n = value.get(key)?.as_f64()?;
            n.is_finite().then(|| n.clamp(min, max) as f32)
        };
        let quality = number("quality", -1., 3.)? + 1.;
        let preset = Self {
            global: value.get("global")?.as_bool()?,
            radius: number("radius", 0.1, 2.)?,
            strength: number("shadowMultiplier", 0., 5.)?,
            power: number("shadowPower", 0., 5.)?,
            detail: number("detailShadowStrength", 0., 5.)?,
            sharpness: number("sharpness", 0., 1.)?,
            samples: [5, 8, 12, 20, 28][quality as usize],
            blur: number("blurPasses", 0., 6.)? as u32,
        };
        (preset.strength > 0. && preset.power > 0.).then_some(preset)
    }

    pub fn choose(choice: &str, authored: Option<Self>) -> Option<Self> {
        match choice {
            "off" => None,
            "low" | "high" => {
                let mut settings = authored.unwrap_or(Self {
                    global: false,
                    radius: 1.2,
                    strength: 1.15,
                    power: 1.,
                    detail: 0.55,
                    sharpness: 0.9,
                    samples: 20,
                    blur: 2,
                });
                (settings.samples, settings.blur) = if choice == "low" { (8, 1) } else { (20, 2) };
                Some(settings)
            }
            _ => authored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn map_default_leaves_stock_content_and_incomplete_presets_alone() {
        assert_eq!(Occlusion::choose("map", None), None);
        assert_eq!(Occlusion::read(&Value::Null), None);
        assert_eq!(Occlusion::read(&json!({"radius": 1.})), None);
        let low = Occlusion::choose("low", None).unwrap();
        assert!(low.samples < Occlusion::choose("high", None).unwrap().samples);
        assert_eq!(Occlusion::choose("off", Some(low)), None);
    }

    #[test]
    fn overrides_change_sampling_without_replacing_the_mods_lighting() {
        let mut data = json!({
            "quality": 3, "global": true, "radius": 8., "shadowMultiplier": 0.75,
            "shadowPower": 1.5, "detailShadowStrength": -0.5, "sharpness": 0.96, "blurPasses": 9
        });
        let authored = Occlusion::read(&data).unwrap();
        assert_eq!((authored.samples, authored.blur), (28, 6));
        assert_eq!((authored.radius, authored.detail), (2., 0.));
        assert_eq!(Occlusion::choose("map", Some(authored)), Some(authored));
        let low = Occlusion::choose("low", Some(authored)).unwrap();
        assert_eq!(
            low,
            Occlusion {
                samples: 8,
                blur: 1,
                ..authored
            }
        );
        data["shadowMultiplier"] = json!(0.);
        assert_eq!(Occlusion::read(&data), None);
    }
}
