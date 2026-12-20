//! Immutable surface parameters shared by map admission and the animated draw
//! list. The same image can appear on glossy and matte parts in a single ship.
use bfe_content_native::loader::{Blend, Material, MaterialKind};

impl super::Vertex {
    /// A baked actor interpolates light and tint independently. Its light
    /// stays in color.rgb. Restore the tint's original D3DCOLOR bytes in the
    /// unused sun/pull slot, with a tag to distinguish black from no tint.
    pub(super) fn actor_rgb(&mut self, rgb: [f32; 3], separate_tint: bool) {
        if separate_tint {
            let [r, g, b] = rgb.map(|c| (c * 255.).round() as u8);
            self.weights0 = [r, g, b, 255];
        } else {
            for (channel, factor) in self.color[..3].iter_mut().zip(rgb) {
                *channel *= factor;
            }
        }
    }
}

/// The same lamp footprint can span several metres on a coarse, vertex-lit
/// floor, but is reconstructed per pixel on a dynamic model.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
enum Points {
    #[default]
    Fragment,
    Vertex,
    Disabled,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(in crate::graphics) struct Finish {
    specular: [u32; 4],
    pub(in crate::graphics) environment: Option<usize>,
    constant_gloss: bool,
    scroll: [u32; 2],
    pub(in crate::graphics) detail: Option<usize>,
    pub(in crate::graphics) model_uv: [u32; 3],
    // A hard edge can coexist with an authored alpha or additive blend.
    pub(in crate::graphics) blended_cutout: bool,
    points: Points,
    // The loader can admit a height field without a base image or layers.
    pub(in crate::graphics) terrain: bool,
}

fn authored<const N: usize>(material: &Material, key: &str) -> Option<[f64; N]> {
    let r = &material.record;
    let values = r[key]
        .as_array()
        .or_else(|| r["material"][key].as_array())?;
    (values.len() >= N).then(|| std::array::from_fn(|i| values[i].as_f64().unwrap_or(0.)))
}

fn scroll(material: &Material) -> Option<[f64; 2]> {
    match &material.extended {
        Some(surface) => surface.scroll,
        None => authored(material, "scroll"),
    }
}

/// Match the actor program selected by static_scene::prop_key_extended. A
/// blended, scrolling or cut-out part may still have a nonzero specular row
/// even when the surface selected the fallback without highlights.
pub(in crate::graphics) fn highlights(material: &Material) -> bool {
    material.flags & 0x21 == 0x21
        && material.blend == Blend::Opaque
        && !material.cutout
        && scroll(material).is_none()
}

impl Finish {
    pub fn glossy(self) -> bool {
        self.specular[0] != 0
    }

    pub fn without_specular(&mut self) {
        self.specular = [0; 4];
        self.environment = None;
        self.constant_gloss = false;
    }

    pub fn reflection(mut self, environment: Option<usize>, constant_gloss: bool) -> Self {
        if self.glossy() {
            self.environment = environment;
            self.constant_gloss = constant_gloss;
        }
        self
    }

    pub(super) fn model_images(&mut self, material: &Material, images: &mut super::Images<'_>) -> Result<(), String> {
        self.detail = material.detail.map(|id| images.get(id)).transpose()?;
        if let Some(surface) = &material.extended {
            let environment = material.environment().map(|id| images.get(id)).transpose()?;
            *self = self.reflection(environment, surface.reflection.constant_gloss());
        }
        Ok(())
    }

    pub fn actor(mut spec: [f64; 4]) -> Self {
        if !spec[1..].iter().any(|&v| v > 0.) || !spec.iter().all(|&v| (v as f32).is_finite()) {
            return Self::default();
        }
        spec[0] = spec[0].max(10.);
        Self {
            specular: spec.map(|v| (v as f32).to_bits()),
            ..Self::default()
        }
    }

    pub fn mesh(material: &Material, placed: bool) -> Self {
        let mut finish = Self::default();
        if material.flags & 0x20 != 0 && (!placed || highlights(material)) {
            let spec = match &material.extended {
                Some(surface) => surface.specular,
                None => authored(material, "specular"),
            };
            if let Some(mut spec) = spec {
                // Static world and placed props have a separate GL binder.
                spec[0] = spec[0].clamp(10., 100.);
                finish = Self::actor(spec);
            }
        }
        if let Some(speed) = scroll(material) {
            finish.scroll = speed.map(|v| {
                if v.abs() <= 1000. {
                    (v as f32).to_bits()
                } else {
                    0
                }
            });
        }
        finish.model_uv = material.model_uv().map(f32::to_bits);
        // Placed props use the actor program's independent blend and mask flags.
        finish.blended_cutout = placed && material.cutout && material.blend != Blend::Opaque;
        finish.terrain = material.kind == MaterialKind::Terrain;
        finish.points = if material.flags & 1 == 0 || material.far {
            Points::Disabled
        } else if placed {
            Points::Fragment
        } else {
            match material.kind {
                MaterialKind::Lit | MaterialKind::Baked => Points::Vertex,
                MaterialKind::Dynamic => Points::Fragment,
                _ => Points::Disabled,
            }
        };
        finish
    }

    /// Actors without detail keep scrolling in the CPU pose stream. With
    /// detail the shader needs the original UV as well, so it does the scroll.
    pub fn actor_uv(mut self, row: &[f64], detail: Option<usize>) -> Self {
        use bfe_render::instances as draw;
        self.detail = detail;
        if row[draw::REC_DETAIL] != 0. {
            self.model_uv = std::array::from_fn(|i| (row[draw::REC_MODEL_UV + i] as f32).to_bits());
        }
        if row[draw::REC_DETAIL] > 0. {
            self.scroll = std::array::from_fn(|i| (row[draw::REC_EXTRA + i] as f32).to_bits());
        }
        self
    }

    pub fn actor_points(mut self, enabled: bool, baked: bool) -> Self {
        self.points = match (enabled, baked) {
            (false, _) => Points::Disabled,
            (true, true) => Points::Vertex,
            (true, false) => Points::Fragment,
        };
        self
    }

    pub fn write(self, data: &mut [f32]) {
        data[..4].copy_from_slice(&self.specular.map(f32::from_bits));
        data[4..6].copy_from_slice(&self.scroll.map(f32::from_bits));
        data[6] = f32::from(self.points as u8);
        data[7] = f32::from(self.environment.is_some()) + 2. * f32::from(self.constant_gloss);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content_native::loader::MaterialKind;
    use serde_json::json;

    #[test]
    fn actor_reflection_keeps_authored_power_and_gloss_source() {
        let mut data = [0.; 8];
        let mut finish = Finish::actor([232., 0.5, 1., 0.]).reflection(Some(17), true);
        finish.write(&mut data);
        assert_eq!(data, [232., 0.5, 1., 0., 0., 0., 0., 3.]);
        assert_eq!(finish.environment, Some(17));
        finish.without_specular();
        assert!(finish == Finish::default());
        Finish::actor([0., 1., 1., 1.]).write(&mut data);
        assert_eq!(data[0], 10.);
        assert_eq!(data[7], 0.);
    }

    #[test]
    fn actor_fallback_does_not_apply_authored_highlights_to_glass() {
        let mut surface = Material {
            kind: MaterialKind::Baked,
            extended: None,
            blend: Blend::Opaque,
            cutout: false,
            double_sided: false,
            flags: 0x21,
            far: false,
            texture: None,
            bump: None,
            detail: None,
            record: json!({"material":{"specular":[303, 0.5, 0.25, 2]}}),
        };
        let parameters = |surface: &Material, placed| {
            let mut data = [0.; 8];
            Finish::mesh(surface, placed).write(&mut data);
            *data.first_chunk::<6>().unwrap()
        };
        let lit = [100., 0.5, 0.25, 2., 0., 0.];
        assert_eq!(parameters(&surface, true), lit);
        surface.blend = Blend::Alpha;
        assert_eq!(parameters(&surface, true), [0.; 6]);
        assert_eq!(parameters(&surface, false), lit);
        surface.blend = Blend::Opaque;
        surface.record["scroll"] = json!([0.125, 1e20]);
        assert_eq!(parameters(&surface, true), [0., 0., 0., 0., 0.125, 0.]);
    }

    #[test]
    fn malformed_or_unused_coefficients_do_not_make_material_variants() {
        for values in [
            [75., 0., 0., 0.],
            [f64::NAN, 1., 0., 1.],
            [1., f64::MAX, 1., 0.],
        ] {
            assert!(Finish::actor(values) == Finish::default());
        }
    }
}
