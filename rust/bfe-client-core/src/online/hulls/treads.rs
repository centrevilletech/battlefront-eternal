//! Wheel sections scroll a named material. Multiple belts can share an image.
use bfe_content_native::loader::Material;
use bfe_render::instances as draw;

#[derive(Clone, Copy, Default)]
pub(super) struct Rates {
    distance: [f64; 2],
    turn: [f64; 2],
}

pub(super) fn sections(pairs: &[(String, String)]) -> Vec<(&str, Rates)> {
    let mut sections = Vec::new();
    for (key, value) in pairs {
        let matches = |name: &str| key.eq_ignore_ascii_case(name)
            || key.len() == 8 && key.eq_ignore_ascii_case(&bfe_content::odf::fnv(name));
        if matches("WheelSection") {
            sections.push(("", Rates::default()));
            continue;
        }
        let Some((name, rates)) = sections.last_mut() else { continue };
        if matches("WheelTexture") {
            *name = value.trim();
        } else if let Ok(n) = value.trim().parse::<f64>() {
            if !n.is_finite() { continue; }
            if matches("WheelVelocToU") { rates.distance[0] = n; }
            if matches("WheelVelocToV") { rates.distance[1] = n; }
            if matches("WheelOmegaToU") { rates.turn[0] = n; }
            if matches("WheelOmegaToV") { rates.turn[1] = n; }
        }
    }
    sections.retain(|(name, _)| !name.is_empty());
    sections
}

/// The scrolling program of a wheel section's material, in the drawing its whole model has
/// (`released`: the 2004 one). A surface with no such program keeps its own and stays still.
pub(super) fn bind(material: &Material, wheels: &[(&str, Rates)], cascades: usize, released: bool) -> Option<(Rates, String)> {
    let name = material.record.get("materialName")?.as_str()?;
    let (_, rates) = wheels.iter().find(|(n, _)| name.eq_ignore_ascii_case(n))?;
    let mut moving = material.clone();
    moving.record["scroll"] = serde_json::json!([0., 0.]);
    let key = if released {
        crate::static_scene::actor_key(&moving, cascades, true)
    } else {
        moving.extended.as_mut()?.scroll = Some([0.; 2]);
        crate::static_scene::prop_key_extended(&moving, cascades, true, false, false)
    };
    key.ok().map(|key| (*rates, key))
}

#[derive(Default)]
pub(super) struct Travel {
    distance: f64,
    turn: f64,
    last: Option<f64>,
}

impl Travel {
    pub(super) fn advance(&mut self, velocity: [f64; 3], yaw: f64, tilt: f64, dt: f64) {
        let last = self.last.replace(yaw).unwrap_or(yaw);
        if dt <= 0. { return; }
        let [x, y, z] = velocity;
        self.distance += ((x * yaw.sin() + z * yaw.cos()) * tilt.cos() + y * tilt.sin()) * dt;
        self.turn += bfe_sim::vehicles::hull::angle(yaw - last);
    }

    pub(super) fn apply(&self, rates: Rates, time: f64, row: &mut [f64]) {
        // Both actor paths subtract scroll * scene time. Supply the accumulated
        // phase on this instance so a change of speed cannot rewind the belt.
        if time > 0. {
            for i in 0..2 {
                let phase = self.distance * rates.distance[i] + self.turn * rates.turn[i];
                row[draw::REC_EXTRA + i] -= phase.fract() / time;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_belts_roll_reverse_and_hold_their_phase_at_rest() {
        use bfe_content_native::loader::{material_swbf2, MaterialKind};
        let pairs = [
            ("WheelSection", "1"), ("WheelTexture", "left"), ("WheelVelocToV", "-0.25"), ("WheelOmegaToU", "1"),
            ("WheelSection", "2"), ("WheelOmegaToU", "-1"), ("WheelTexture", "RIGHT"), ("WheelVelocToV", "-0.25"),
        ].map(|(k, v)| (k.to_string(), v.to_string()));
        let wheels = sections(&pairs);
        let for_part = |name| {
            let record = serde_json::json!({"materialName":name, "texture":"shared"});
            bind(&material_swbf2(record, MaterialKind::Dynamic, 1, None, None), &wheels, 0, true)
        };
        assert!(for_part("body").is_none());
        let (left, key) = for_part("left").unwrap();
        let (right, _) = for_part("right").unwrap();
        assert_ne!(key, crate::static_scene::actor_key(
            &material_swbf2(serde_json::json!({}), MaterialKind::Dynamic, 1, None, None), 0, true).unwrap());
        // Resolved for the 2005 drawing of its model but without that surface: it stays still.
        let plain = material_swbf2(serde_json::json!({"materialName":"left"}), MaterialKind::Dynamic, 1, None, None);
        assert!(bind(&Material { extended: None, ..plain }, &wheels, 0, false).is_none());
        let offset = |travel: &Travel, rate, time: f64| {
            let mut row = [0.; draw::REC_STRIDE];
            travel.apply(rate, time, &mut row);
            [-time * row[draw::REC_EXTRA], -time * row[draw::REC_EXTRA + 1]]
        };
        let mut t = Travel::default();
        t.advance([0., 0., 2.], 0., 0., 0.5);
        assert_eq!(offset(&t, left, 5.), [0., -0.25]);
        t.advance([0.; 3], 0., 0., 2.);
        assert_eq!(offset(&t, right, 7.), [0., -0.25]);
        t.advance([0., 0., -2.], 0., 0., 0.5);
        assert_eq!(offset(&t, left, 8.), [0., 0.]);
        t.advance([0.; 3], 3.1, 0., 0.);
        t.advance([0.; 3], -3.1, 0., 0.1);
        let turn = offset(&t, left, 9.)[0];
        assert!(turn > 0.08 && turn < 0.09);
        assert_eq!(offset(&t, right, 9.)[0], -turn);
    }
}
