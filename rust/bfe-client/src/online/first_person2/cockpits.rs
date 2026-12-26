//! Rigid first-person models use the seat camera and the view pass. They
//! have neither soldier tracks nor an independently animated weapon.
use super::*;

use crate::online::seat_cockpit::{canonical, Cockpits, Fit, Seat, FLYER_PLACE, PLACE};

/// Repeated sections (including inherited overrides) address the same seat.
/// A stationary turret's first control can be TURRET1 with an empty BODY.
fn sources(unit: &Source) -> Vec<Option<(String, f64)>> {
    let mut choices: Vec<(&str, Option<String>, f64)> = Vec::new();
    let hash = bfe_content::odf::fnv("FirstPerson");
    let tension = bfe_content::odf::fnv("CockpitTension");
    for section in unit.get("vehicleSections").and_then(Source::as_array).unwrap_or_default() {
        let Some(name) = section.get("name").and_then(Source::as_str) else { continue };
        let index = choices.iter().position(|(key, ..)| name.eq_ignore_ascii_case(key))
            .unwrap_or_else(|| {
                choices.push((name, None, 0.));
                choices.len() - 1
            });
        for pair in section.get("properties").and_then(Source::as_array).unwrap_or_default() {
            if pair.at(0).and_then(Source::as_str).is_some_and(|k|
                k.eq_ignore_ascii_case("FirstPerson") || k.eq_ignore_ascii_case(&hash)) {
                choices[index].1 = pair.at(1).and_then(Source::as_str).filter(|s| s.contains(';')).map(canonical);
            } else if pair.at(0).and_then(Source::as_str).is_some_and(|k|
                k.eq_ignore_ascii_case("CockpitTension") || k.eq_ignore_ascii_case(&tension)) {
                choices[index].2 = bfe_content::odf::num(pair.at(1), 0.).clamp(0., 1000.);
            }
        }
    }
    if matches!(unit.get("base").and_then(Source::as_str),
        Some("armedbuilding" | "armedbuildingdynamic" | "turret" | "defensegridturret"))
    {
        return vec![choices.into_iter().find_map(|(_, source, tension)| Some((source?, tension)))];
    }
    choices.into_iter().map(|(_, source, tension)| Some((source?, tension))).collect()
}

pub(super) fn requests(battle: &bfe_content::battle::Battle) -> HashMap<String, Vec<(Seat, Fit)>> {
    let mut out = HashMap::<String, Vec<(Seat, Fit)>>::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |name: &str, unit: &Source| {
        let class = audio_control::swbf2::zero_hash(name);
        if unit.get("vehicleSections").is_none() || !seen.insert(class) { return; }
        let flyer = unit.get("base").and_then(Source::as_str)
            .is_some_and(|base| ["flyer", "commandflyer"].iter().any(|flyer| base.eq_ignore_ascii_case(flyer)));
        for (index, source) in sources(unit).into_iter().enumerate() {
            if let Some((source, tension)) = source {
                let fit = Fit { tension, place: if flyer { FLYER_PLACE } else { PLACE } };
                out.entry(source).or_default().push(((class, index), fit));
            }
        }
    };
    // Battle sides already contain only the mission's selected packages.
    for side in &battle.sides {
        if let Some(units) = side.units.as_object() {
            for (name, unit) in units.entries() {
                add(name, unit);
            }
        }
    }
    // A chair can control a map-local gun absent from the side roster.
    if let Some(map) = battle.swbf2.as_ref().map(|b| &b.map_admission) {
        if let Some(units) = map.map_classes.as_ref().and_then(|table| table.get("entc")) {
            for placed in &map.placed {
                if let Some(unit) = units.get(&placed.class.to_ascii_lowercase()) {
                    add(&placed.class, unit);
                }
            }
        }
    }
    out
}

pub(super) async fn admit(
    prepared: Cockpits<Vec<PreparedPart>>, bridge: &mut Bridge, textures: &[u32],
) -> Result<Cockpits<Vec<(Row, bool)>>, String> {
    let mut prepared = prepared;
    let mut models = Vec::with_capacity(prepared.models.len());
    for model in std::mem::take(&mut prepared.models) {
        if crate::loading_work::checkpoint().await {
            bridge.r.core.state.reset();
        }
        let mut parts = Vec::with_capacity(model.len());
        for part in model {
            parts.push(register_view_part(bridge, textures, part.geometry, part.material, 0)?);
        }
        models.push(parts);
    }
    Ok(prepared.with_models(models))
}

impl Views {
    /// The seat the player looks out of, none on foot or in the chase view, and the camera's place.
    pub(crate) fn select_cockpit(&mut self, seat: Option<Seat>, camera: &Matrix4, wide: f64, dt: f64) {
        self.cockpits.select(seat, camera, wide, dt);
    }

    pub(crate) fn cockpit_active(&self) -> bool {
        self.cockpits.current().is_some()
    }

    /// Keeps explicit forced eye views even when the seat has no overlay.
    pub(crate) fn cockpit_mode(&self, seat: Seat, forced: u8) -> u8 {
        if forced == 0 && !self.cockpits.has(seat) { 1 } else { forced }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_views_keep_seat_indices_and_their_tension() {
        let unit = bfe_content::json::parse(r#"{"base":"flyer","vehicleSections":[
            {"name":"BODY","properties":[["FirstPerson","F/one;Pilot"],["CockpitTension","22"]]},
            {"name":"gunner","properties":[["FirstPerson","F/old;Gunner"]]},
            {"name":"GUNNER","properties":[["FirstPerson","F/two;Gunner"]]},
            {"name":"passenger","properties":[]} ]}"#).unwrap();
        assert_eq!(sources(&unit), [Some(("f/one;pilot".into(), 22.)), Some(("f/two;gunner".into(), 0.)), None]);
    }

    #[test]
    fn cockpit_parts_preserve_their_view_local_vertices_and_own_textures() {
        let doc = serde_json::json!({"parts":[{"bone":null,"vertexOffset":0,"vertexCount":3,
            "indexOffset":0,"indexCount":3,"texture":"Glass","material":{"flags":1}}]});
        let mut vertices = [0_u8; 96];
        vertices[8..12].copy_from_slice(&(-2_f32).to_le_bytes());
        let index: Vec<_> = [0_u32, 1, 2].into_iter().flat_map(u32::to_le_bytes).collect();
        let textures = HashMap::from([("glass".into(), 5)]);
        let parts = parse_parts(&doc, &vertices, &index, &textures, &[]).unwrap();
        assert_eq!(parts[0].material.texture, Some(5));
        assert_eq!(parts[0].geometry.buffers[0], vertices);
        let mut cockpit = Cockpits::default();
        cockpit.bind(&[((1, 0), Fit::default()), ((2, 1), Fit::default())], &[], parts);
        assert_eq!(cockpit.models.len(), 1);
        assert!(cockpit.has((1, 0)) && cockpit.has((2, 1)) && !cockpit.has((1, 1)));
    }

    #[test]
    fn bad_rig_indices_identify_the_authored_part_without_private_paths() {
        let mut doc = serde_json::json!({"parts":[
            {"vertexCount":0,"indexCount":0},
            {"vertexOffset":0,"vertexCount":3,"indexOffset":0,"indexCount":3}
        ]});
        let index: Vec<_> = [0_u32, 1, 5].into_iter().flat_map(u32::to_le_bytes).collect();
        for (name, label) in [("test_cockpit", "test_cockpit"), (r"C:\user\file", "<unknown>")] {
            doc["model"] = name.into();
            let error = parse_parts(&doc, &[0; 96], &index, &HashMap::new(), &[])
                .err().expect("out-of-range rig indices were admitted");
            assert_eq!(error, format!("first-person rig {label} part 1: geometry index exceeds vertex storage (index 5 at element 2, vertex count 3)"));
        }
    }

    #[test]
    fn turret_uses_its_control_view_and_a_walker_uses_its_body() {
        let unit = bfe_content::json::parse(r#"{"base":"armedbuilding","vehicleSections":[
            {"name":"BODY","properties":[]},{"name":"TURRET1","properties":[["FirstPerson","F/s;scope"]]}]}"#).unwrap();
        assert_eq!(sources(&unit), [Some(("f/s;scope".into(), 0.))]);
        let unit = bfe_content::json::parse(r#"{"base":"commandwalker","vehicleSections":[
            {"name":"BODY","properties":[["FirstPerson","F/w;walker"]]},
            {"name":"turret","properties":[]}]}"#).unwrap();
        assert_eq!(sources(&unit), [Some(("f/w;walker".into(), 0.)), None]);
    }
}
