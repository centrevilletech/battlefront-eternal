//! Rigid first-person models use the seat camera and the view pass. They
//! have neither soldier tracks nor an independently animated weapon.
use super::*;

type Seat = (u32, usize);

pub(super) struct Cockpits<T> {
    seats: HashMap<Seat, usize>,
    models: Vec<Vec<T>>,
    active: Option<usize>,
    pub(super) world: Matrix4,
}

impl<T> Default for Cockpits<T> {
    fn default() -> Self {
        Self { seats: HashMap::new(), models: Vec::new(), active: None, world: Matrix4::default() }
    }
}

pub(super) fn canonical(source: &str) -> String {
    source.trim().replace('\\', "/").to_ascii_lowercase()
}

/// Repeated sections (including inherited overrides) address the same seat.
/// A stationary turret's first control can be TURRET1 with an empty BODY.
fn sources(unit: &Source) -> Vec<Option<String>> {
    let mut choices: Vec<(&str, Option<String>)> = Vec::new();
    let hash = bfe_content::odf::fnv("FirstPerson");
    for section in unit.get("vehicleSections").and_then(Source::as_array).unwrap_or_default() {
        let Some(name) = section.get("name").and_then(Source::as_str) else { continue };
        let index = choices.iter().position(|(key, _)| name.eq_ignore_ascii_case(key))
            .unwrap_or_else(|| {
                choices.push((name, None));
                choices.len() - 1
            });
        for pair in section.get("properties").and_then(Source::as_array).unwrap_or_default() {
            if pair.at(0).and_then(Source::as_str).is_some_and(|k|
                k.eq_ignore_ascii_case("FirstPerson") || k.eq_ignore_ascii_case(&hash)) {
                choices[index].1 = pair.at(1).and_then(Source::as_str).filter(|s| s.contains(';')).map(canonical);
            }
        }
    }
    if matches!(unit.get("base").and_then(Source::as_str),
        Some("armedbuilding" | "armedbuildingdynamic" | "turret" | "defensegridturret"))
    {
        return vec![choices.into_iter().find_map(|(_, source)| source)];
    }
    choices.into_iter().map(|(_, source)| source).collect()
}

pub(super) fn requests(battle: &bfe_content::battle::Battle) -> HashMap<String, Vec<Seat>> {
    let mut out = HashMap::<String, Vec<Seat>>::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |name: &str, unit: &Source| {
        let class = audio_control::swbf2::zero_hash(name);
        if unit.get("vehicleSections").is_none() || !seen.insert(class) { return; }
        for (index, source) in sources(unit).into_iter().enumerate() {
            if let Some(source) = source {
                out.entry(source).or_default().push((class, index));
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

impl Cockpits<PreparedPart> {
    pub(super) fn bind(&mut self, seats: &[Seat], parts: Vec<PreparedPart>) {
        if parts.is_empty() { return; }
        for &seat in seats {
            self.seats.insert(seat, self.models.len());
        }
        self.models.push(parts);
    }

    pub(super) async fn admit(self, bridge: &mut Bridge, textures: &[u32]) -> Result<Cockpits<(Row, bool)>, String> {
        let mut models = Vec::with_capacity(self.models.len());
        for model in self.models {
            if crate::loading_work::checkpoint().await {
                bridge.r.core.state.reset();
            }
            let mut parts = Vec::with_capacity(model.len());
            for part in model {
                parts.push(register_view_part(bridge, textures, part.geometry, part.material, 0)?);
            }
            models.push(parts);
        }
        Ok(Cockpits { seats: self.seats, models, ..Default::default() })
    }
}

impl<T> Cockpits<T> {
    fn mode(&self, seat: Seat, forced: u8) -> u8 {
        // Keep explicit forced eye views even when the seat has no overlay.
        if forced == 0 && !self.seats.contains_key(&seat) { 1 } else { forced }
    }

    fn select(&mut self, seat: Option<Seat>) {
        self.active = seat.and_then(|key| self.seats.get(&key).copied());
    }

    pub(super) fn current(&self) -> Option<&[T]> {
        self.models.get(self.active?).map(Vec::as_slice)
    }
}

impl Views {
    pub(crate) fn select_cockpit(&mut self, seat: Option<Seat>, world: Matrix4) {
        self.cockpits.select(seat);
        // Vehicle FPMs already face down the camera's negative Z axis.
        self.cockpits.world = world;
    }

    pub(crate) fn cockpit_active(&self) -> bool {
        self.cockpits.active.is_some()
    }

    pub(crate) fn cockpit_mode(&self, seat: Seat, forced: u8) -> u8 {
        self.cockpits.mode(seat, forced)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_views_keep_seat_indices_and_clear_when_leaving_first_person() {
        let unit = bfe_content::json::parse(r#"{"base":"flyer","vehicleSections":[
            {"name":"BODY","properties":[["FirstPerson","F/one;Pilot"]]},
            {"name":"gunner","properties":[["FirstPerson","F/old;Gunner"]]},
            {"name":"GUNNER","properties":[["FirstPerson","F/two;Gunner"]]},
            {"name":"passenger","properties":[]} ]}"#).unwrap();
        assert_eq!(sources(&unit), [Some("f/one;pilot".into()), Some("f/two;gunner".into()), None]);
        let mut views = Cockpits {
            seats: HashMap::from([((10, 0), 0), ((10, 1), 1)]),
            models: vec![vec![1], vec![2]], ..Default::default()
        };
        assert_eq!(views.mode((10, 0), 0), 0);
        assert_eq!(views.mode((10, 1), 1), 1);
        assert_eq!(views.mode((10, 2), 0), 1);
        assert_eq!(views.mode((10, 2), 2), 2);
        for (key, visible) in [(Some((10, 0)), Some(1)), (None, None), (Some((10, 1)), Some(2)),
                               (Some((10, 2)), None), (Some((11, 0)), None)] {
            views.select(key);
            assert_eq!(views.current().map(|p| p[0]), visible);
        }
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
        cockpit.bind(&[(1, 0), (2, 1)], parts);
        assert_eq!(cockpit.models.len(), 1);
        assert_eq!(cockpit.seats.get(&(1, 0)), cockpit.seats.get(&(2, 1)));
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
        assert_eq!(sources(&unit), [Some("f/s;scope".into())]);
        let unit = bfe_content::json::parse(r#"{"base":"commandwalker","vehicleSections":[
            {"name":"BODY","properties":[["FirstPerson","F/w;walker"]]},
            {"name":"turret","properties":[]}]}"#).unwrap();
        assert_eq!(sources(&unit), [Some("f/w;walker".into()), None]);
    }
}
