//! The sun in the sky: a map's SunFlare (the disc and its halo of three
//! rings), drawn over the sky dome and behind the models on its horizon,
//! where the map's settings stand it, and while it is on the screen its glare
//! (the flare-outs) and spikes. The settings come from the prepared
//! content's list of suns (tools/zero_sun.py); a map not listed has no sun,
//! and content without the list draws none.
use crate::{render_bridge::Bridge, storm_host::{item, Item}};
use bfe_content_native::{geometry::{Attribute, Geometry, Scalar}, BattleContent};
use bfe_render::far;

/// The list of suns in prepared content.
pub const FILE: &str = "common/sky/suns.json";

pub struct SunHost {
    item: Item,
    /// The direction to the disc authored in the map's flare settings.
    flare_aim: [f64; 3],
    pub enhanced: bool,
}

fn rgba(value: &serde_json::Value, alpha: bool) -> [f64; 4] {
    let at = |i: usize, default: f64| value[i].as_f64().filter(|v| v.is_finite()).unwrap_or(default) / 255.;
    [at(0, 255.), at(1, 255.), at(2, 255.), if alpha { at(3, 255.) } else { 1. }]
}

impl SunHost {
    /// None when the map has no sun (or the content lists none yet).
    pub fn new(bridge: &mut Bridge, content: &BattleContent, slot: &mut usize) -> Result<Option<Self>, String> {
        let Some(map) = content.map["name"].as_str() else { return Ok(None) };
        let Ok(bytes) = content.textures.read(FILE) else { return Ok(None) };
        let Ok(list) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return Ok(None) };
        let sun = &list["maps"][map.to_lowercase().as_str()];
        // The settings give where the light travels; the sun stands the other way.
        let light: [f64; 3] = std::array::from_fn(|i| sun["direction"][i].as_f64().unwrap_or(f64::NAN));
        let length = (light[0] * light[0] + light[1] * light[1] + light[2] * light[2]).sqrt();
        if !sun.is_object() || !length.is_finite() || length < 0.5 {
            return Ok(None);
        }
        let quad = Geometry {
            buffers: vec![
                [-1f32, -1., 0., 1., -1., 0., -1., 1., 0., 1., 1., 0.].iter().flat_map(|x| x.to_le_bytes()).collect(),
                [0f32, 0., 1., 0., 0., 1., 1., 1.].iter().flat_map(|x| x.to_le_bytes()).collect(),
            ],
            attributes: vec![
                Attribute { name: "position".into(), buffer: 0, size: 3, scalar: Scalar::Float, normalized: false, stride: 0, offset: 0 },
                Attribute { name: "uv".into(), buffer: 1, size: 2, scalar: Scalar::Float, normalized: false, stride: 0, offset: 0 },
            ],
            indices: vec![0, 1, 2, 2, 1, 3],
            vertices: 4,
            groups: vec![],
        };
        // Added to the dome's picture, after the dome and before the models that stand on its horizon.
        let blend = [glow::FUNC_ADD, glow::FUNC_ADD, glow::ONE, glow::ONE, glow::ZERO, glow::ONE];
        let item = item(bridge, "effects/sun-s2", &quad, None, 2 | far::F_BLEND | far::F_SKY, &blend, -100000. + 0.5, slot)?;
        let size = sun["size"].as_f64().filter(|v| v.is_finite() && *v >= 0.).unwrap_or(0.);
        let disc = rgba(&sun["color"], false);
        item.set(bridge, "sunDisc", &[disc[0], disc[1], disc[2], size]);
        let mut radii = [0.; 3];
        for (k, name) in ["sunRing0", "sunRing1", "sunRing2"].into_iter().enumerate() {
            let ring = &sun["rings"][k];
            radii[k] = ring["radius"].as_f64().filter(|v| v.is_finite() && *v >= 0.).unwrap_or(0.);
            item.set(bridge, name, &rgba(&ring["color"], true));
        }
        item.set(bridge, "sunRadii", &radii);
        // The glare while the sun is on the screen: its copies out to the flare-out size, the
        // first copy's alpha, and the spikes.
        let number = |key: &str, default: f64| sun[key].as_f64().filter(|v| v.is_finite() && *v >= 0.).unwrap_or(default);
        let copies = number("flareOuts", 40.).min(64.).floor();
        item.set(bridge, "sunFlare", &[number("flareOutSize", 0.), copies, number("flareOutAlpha", 70.).min(255.) / 255., number("spikeSize", 0.)]);
        item.set(bridge, "sunSpike", &rgba(&sun["spikeColor"], true));
        let aim = light.map(|v| -v / length);
        eprintln!("map sun: disc {size}, halo out to {}, {:.0} degrees up", radii[2], aim[1].asin().to_degrees());
        Ok(Some(Self { item, flare_aim: aim, enhanced: true }))
    }

    /// The map's immutable picture, available before the first GL frame.
    /// storm_host::item reserves the visibility word and the model matrix.
    /// Skip sunAim too, as frame() only writes it when GL draws the sky.
    pub(crate) fn picture<'a>(&self, input: &'a [f64]) -> Option<([f64; 3], &'a [f64; 27])> {
        let start = self.item.slot + 1 + 16 + 4;
        Some((self.flare_aim, input.get(start..)?.first_chunk()?))
    }

    /// The frame: the sun draws, in the look the sky setting asks for.
    pub fn frame(&self, bridge: &mut Bridge, sunlight: [f64; 3]) {
        let aim = disc_aim(self.flare_aim, sunlight, self.enhanced);
        bridge.r.far.input[self.item.slot] = 1.;
        self.item.set(bridge, "sunAim", &[aim[0], aim[1], aim[2], f64::from(u8::from(self.enhanced))]);
    }

    pub fn hide(&self, input: &mut [f64]) {
        input[self.item.slot] = 0.;
    }
}

pub(crate) fn disc_aim(flare: [f64; 3], sunlight: [f64; 3], enhanced: bool) -> [f64; 3] {
    if enhanced {
        let [x, y, z] = sunlight;
        let length = (x * x + y * y + z * z).sqrt();
        if length.is_finite() && length > 0.0 {
            return sunlight.map(|v| -v / length);
        }
    }
    flare
}

#[cfg(test)]
mod tests {
    use super::disc_aim;

    #[test]
    fn enhanced_places_the_disc_at_the_source_of_the_outdoor_light() {
        let flare = [0., 1., 0.];
        let sunlight = [0., -3., 4.];
        assert_eq!(disc_aim(flare, sunlight, false), flare);
        assert_eq!(disc_aim(flare, sunlight, true), [0., 0.6, -0.8]);
        assert_eq!(disc_aim(flare, [0.; 3], true), flare);
    }
}
