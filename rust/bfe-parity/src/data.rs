//! What the player's own game data states: the class records of a prepared
//! content folder (units, vehicles, seats, mounted turrets, vehicle pads,
//! weapons, ordnance, explosions), its command posts and its mission rules,
//! keyed the way the live world's numbers are keyed (`crate::Live`). Nothing
//! here knows a value: every number comes from the files read.
//!
//! Both games' prepared folders are read by one walker. A record is an object
//! naming its class (`class`, or `name` in a class table); its context says
//! what it is (a `weapons` array holds weapons, an `ordnance` key an
//! ordnance, an `Explosion...` key an explosion, a class table's `wpnc`,
//! `ordc` and `expc` sections the same). A key is looked up the way the
//! 2005 game's class files read: the last `[name, value]` property of that
//! name (or its 32-bit FNV-1a hash), in any case; a record without properties
//! (the 2004 game's) by its own field.

use bfe_content::odf::fnv;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// The kind of a class record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Unit,
    Seat,
    Turret,
    Pad,
    Weapon,
    Ordnance,
    Explosion,
    Post,
    Team,
}

impl Kind {
    /// The record kind a live area's subject is found under.
    pub fn of_area(area: &str) -> Option<Kind> {
        Some(match area {
            "soldier" | "movement" | "vehicle" | "space craft" => Kind::Unit,
            "weapon" | "melee" => Kind::Weapon,
            "seat" => Kind::Seat,
            "pad" => Kind::Pad,
            "ordnance" => Kind::Ordnance,
            "explosion" => Kind::Explosion,
            "post" => Kind::Post,
            "team" => Kind::Team,
            "turret" | "ground turret" | "mounted turret" => Kind::Turret,
            _ => return None,
        })
    }
}

/// Whether a stored property key names `key`, either as plain text (any case)
/// or as its 8-hex-digit 32-bit FNV-1a hash.
pub fn key_matches(raw: &str, key: &str) -> bool {
    raw.eq_ignore_ascii_case(key)
        || (raw.len() == 8 && raw.bytes().all(|b| b.is_ascii_hexdigit()) && raw.eq_ignore_ascii_case(&fnv(key)))
}

fn is_control_section(raw: &str) -> bool {
    raw.eq_ignore_ascii_case("4cbe283c")
        || raw.eq_ignore_ascii_case("1cd9f762")
        || key_matches(raw, "ControlSection")
        || key_matches(raw, "FLYERSECTION")
        || key_matches(raw, "WALKERSECTION")
        || key_matches(raw, "HOVERSECTION")
}

fn is_leg_pair(raw: &str) -> bool {
    raw.eq_ignore_ascii_case("2aea4add") || key_matches(raw, "WalkerLegPair") || key_matches(raw, "LegPair")
}

fn is_fire_point(raw: &str) -> bool {
    raw.eq_ignore_ascii_case("0df83e75")
        || key_matches(raw, "FirePointName")
        || key_matches(raw, "FireNodeName")
        || key_matches(raw, "FirePoint")
}

/// One record: its fields as text, in order (a later one of a name wins), the
/// file it came from relative to the content folder, and its base.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Record {
    pub fields: Vec<(String, String)>,
    pub file: String,
    /// The class's base class (`soldier`, `cannon`, `bolt`...).
    pub base: String,
}

impl Record {
    /// The last value named `key`, in any case or as its FNV-1a hash.
    pub fn text(&self, key: &str) -> Option<&str> {
        let hashed = fnv(key);
        self.fields
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(key) || k.eq_ignore_ascii_case(&hashed))
            .map(|(_, v)| v.as_str())
    }

    /// The last value named `key` as a number: its first word.
    pub fn number(&self, key: &str) -> Option<f64> {
        self.text(key).and_then(number)
    }

    /// Every value named `key`, in order (plain name or FNV-1a hash).
    pub fn all<'a>(&'a self, key: &'a str) -> Vec<&'a str> {
        let hashed = fnv(key);
        self.fields
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(key) || k.eq_ignore_ascii_case(&hashed))
            .map(|(_, v)| v.as_str())
            .collect()
    }
}

/// A text's first word as a number.
pub fn number(text: &str) -> Option<f64> {
    text.split_ascii_whitespace().next()?.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// A text's first two words as a pair of numbers.
pub fn pair(text: &str) -> Option<[f64; 2]> {
    let mut w = text.split_ascii_whitespace();
    let a = w.next()?.parse::<f64>().ok().filter(|v| v.is_finite())?;
    let b = w.next()?.parse::<f64>().ok().filter(|v| v.is_finite())?;
    Some([a, b])
}

/// Splits a 2005 vehicle record's properties into per-seat records, following
/// the control-section and `VehiclePosition` rules before `ChunkSection`.
/// Returns `(body_record, seats)` where `body_record` holds body-scoped keys
/// plus hull-wide metadata (`MaxHealth`, springs, legs, damage, hit locations).
fn split_swbf2_vehicle(raw: &Record) -> (Record, Vec<Record>) {
    #[derive(Default)]
    struct RawAimer {
        node: Option<String>,
        has_barrel: bool,
        fire_points: Vec<String>,
        hierarchy: i32,
        keys: Vec<(String, String)>,
    }
    #[derive(Default)]
    struct RawWeapon {
        name: Option<String>,
        ammo: Option<f64>,
        aimers: Vec<RawAimer>,
    }
    #[derive(Default)]
    struct RawSeat {
        name: String,
        position: Option<String>,
        fields: Vec<(String, String)>,
        weapons: Vec<RawWeapon>,
        seat_aimers: Vec<RawAimer>,
        cur_weapon: Option<usize>,
        cur_aimer: Option<(Option<usize>, usize)>,
    }
    impl RawSeat {
        fn ensure_aimer(&mut self) -> &mut RawAimer {
            if let Some((w, a)) = self.cur_aimer {
                return match w {
                    Some(wi) => &mut self.weapons[wi].aimers[a],
                    None => &mut self.seat_aimers[a],
                };
            }
            let target = match self.cur_weapon {
                Some(wi) => {
                    self.weapons[wi].aimers.push(RawAimer::default());
                    (Some(wi), self.weapons[wi].aimers.len() - 1)
                }
                None => {
                    self.seat_aimers.push(RawAimer::default());
                    (None, self.seat_aimers.len() - 1)
                }
            };
            self.cur_aimer = Some(target);
            match target.0 {
                Some(wi) => &mut self.weapons[wi].aimers[target.1],
                None => &mut self.seat_aimers[target.1],
            }
        }
    }

    let mut seats: Vec<RawSeat> = Vec::new();
    let mut hull_section = true;
    let mut hull_max_health: Option<String> = None;
    let mut springs: u32 = 0;
    let mut leg_pairs: u32 = 0;
    let mut hit_locations: Vec<String> = Vec::new();
    let mut hull_extra: Vec<(String, String)> = Vec::new();
    let mut past_chunks = false;

    for (k, v) in &raw.fields {
        if key_matches(k, "AddSpringBody") {
            springs = (springs + 1).min(6);
        }
        if is_leg_pair(k) {
            leg_pairs += 1;
        }
        if key_matches(k, "HitLocation") {
            hit_locations.push(v.clone());
        }
        if key_matches(k, "ChunkSection") {
            past_chunks = true;
            continue;
        }
        if past_chunks {
            // Hull-wide keys that follow ChunkSection in 2005 class files.
            if key_matches(k, "MovingTurnOnly")
                || key_matches(k, "WaterDamageAmount")
                || key_matches(k, "WaterDamageInterval")
                || key_matches(k, "MaxTerrainAngle")
                || key_matches(k, "ReverseBackwardSteering")
                || key_matches(k, "FloatsOnWater")
                || key_matches(k, "EnergyBar")
                || key_matches(k, "EnergyAutoRestore")
                || key_matches(k, "EnergyBoostDrain")
                || key_matches(k, "BoostSpeed")
                || key_matches(k, "BoostAcceleration")
                || key_matches(k, "BoostTurnSpeed")
            {
                hull_extra.push((k.clone(), v.clone()));
            } else if key_matches(k, "AimerNodeName")
                || key_matches(k, "AimerPitchLimits")
                || key_matches(k, "AimerYawLimits")
                || key_matches(k, "AimerYawRate")
                || key_matches(k, "AimerPitchRate")
            {
                if let Some(seat) = seats.last_mut() {
                    let a = seat.ensure_aimer();
                    if key_matches(k, "AimerNodeName") {
                        a.node = Some(v.clone());
                    } else {
                        a.keys.push((k.clone(), v.clone()));
                    }
                }
            }
            continue;
        }
        let section = is_control_section(k);
        if section {
            hull_section = v.eq_ignore_ascii_case("BODY");
        }
        if hull_section && key_matches(k, "MaxHealth") {
            hull_max_health = Some(v.clone());
        }
        if section && v.eq_ignore_ascii_case("BODY") && seats.last().is_some_and(|s| s.name.eq_ignore_ascii_case("BODY")) {
            continue;
        }
        let seat_pos = (key_matches(k, "VehiclePosition") && v.starts_with("common.vehiclepositions.")).then_some(v);
        let new_pos = seat_pos.is_some_and(|p| {
            seats.last().is_some_and(|s| !s.weapons.is_empty() && s.position.as_deref().is_some_and(|held| held != p))
        });
        if section || seats.is_empty() || new_pos {
            let name = if section {
                v.clone()
            } else if new_pos {
                format!("SEAT{}", seats.len() + 1)
            } else {
                "BODY".to_string()
            };
            seats.push(RawSeat { name, ..Default::default() });
        }
        let seat = seats.last_mut().expect("seat pushed");
        if let Some(p) = seat_pos {
            seat.position.get_or_insert_with(|| p.clone());
        }
        if key_matches(k, "WeaponSection") {
            // `WeaponSection = 1` following a lone `WeaponName` without a prior
            // WeaponSection attaches aimers to that first weapon (e.g. snowspeeder).
            let slot = number(v).map(|n| n as usize);
            if slot == Some(1) && seat.weapons.len() == 1 && seat.weapons[0].aimers.is_empty() {
                seat.cur_weapon = Some(0);
            } else {
                seat.weapons.push(RawWeapon::default());
                seat.cur_weapon = Some(seat.weapons.len() - 1);
            }
            seat.cur_aimer = None;
            continue;
        }
        if key_matches(k, "WeaponName") {
            let wi = match seat.cur_weapon {
                Some(i) if seat.weapons[i].name.is_none() => i,
                _ => {
                    seat.weapons.push(RawWeapon::default());
                    let i = seat.weapons.len() - 1;
                    seat.cur_weapon = Some(i);
                    i
                }
            };
            seat.weapons[wi].name = Some(v.clone());
            continue;
        }
        if key_matches(k, "WeaponAmmo") {
            if let Some(wi) = seat.cur_weapon {
                seat.weapons[wi].ammo = number(v).or(Some(0.0));
            }
            continue;
        }
        if key_matches(k, "NextAimer") {
            seat.cur_aimer = None;
            continue;
        }
        if key_matches(k, "HierarchyLevel") {
            let a = seat.ensure_aimer();
            a.hierarchy = number(v).unwrap_or(0.0) as i32;
            continue;
        }
        if key_matches(k, "AimerNodeName") {
            let a = seat.ensure_aimer();
            a.node = Some(v.clone());
            continue;
        }
        if key_matches(k, "BarrelNodeName") {
            if !v.is_empty() {
                let a = seat.ensure_aimer();
                a.has_barrel = true;
            }
            continue;
        }
        if is_fire_point(k) {
            if !v.is_empty() {
                let a = seat.ensure_aimer();
                a.fire_points.push(v.clone());
            }
            continue;
        }
        if key_matches(k, "AimerPitchLimits")
            || key_matches(k, "AimerYawLimits")
            || key_matches(k, "AimerYawRate")
            || key_matches(k, "AimerPitchRate")
        {
            let a = seat.ensure_aimer();
            a.keys.push((k.clone(), v.clone()));
            continue;
        }
        if !section {
            seat.fields.push((k.clone(), v.clone()));
        }
    }

    let mut body_fields = seats.first().map(|s| s.fields.clone()).unwrap_or_default();
    if let Some(mh) = hull_max_health {
        body_fields.push(("MaxHealth".into(), mh));
    }
    body_fields.extend(hull_extra);
    body_fields.push(("SeatCount".into(), seats.len().to_string()));
    if springs > 0 {
        body_fields.push(("SpringCount".into(), springs.to_string()));
    }
    if leg_pairs > 0 {
        body_fields.push(("LegPairCount".into(), leg_pairs.to_string()));
    }
    for hl in hit_locations {
        body_fields.push(("HitLocation".into(), hl));
    }
    let body = Record { fields: body_fields, file: raw.file.clone(), base: raw.base.clone() };

    let seat_records = seats
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            let mut f = s.fields;
            f.push(("_seatIndex".into(), i.to_string()));
            let weapon_count = s.weapons.iter().filter(|w| w.name.is_some()).count();
            f.push(("WeaponCount".into(), weapon_count.to_string()));
            let mut aimer_count = 0usize;
            let mut muzzle_count = 0usize;
            let mut model_rack_muzzles = false;
            let mut first_aimer_keys: Option<Vec<(String, String)>> = None;
            for w in s.weapons.iter().filter(|w| w.name.is_some()) {
                let list = if w.aimers.is_empty() { &s.seat_aimers } else { &w.aimers };
                let mut weapon_muzzles: Vec<String> = Vec::new();
                for a in list {
                    if a.node.as_deref().is_some_and(|n| !n.is_empty()) || a.has_barrel {
                        aimer_count += 1;
                        if first_aimer_keys.is_none() {
                            first_aimer_keys = Some(a.keys.clone());
                        }
                    }
                    if a.hierarchy != 0 {
                        continue;
                    }
                    if !a.fire_points.is_empty() {
                        for fp in &a.fire_points {
                            let low = fp.to_ascii_lowercase();
                            if !weapon_muzzles.contains(&low) {
                                weapon_muzzles.push(low);
                            }
                        }
                    } else if let Some(node) = a.node.as_deref().filter(|n| !n.is_empty()) {
                        let low = node.to_ascii_lowercase();
                        if low == "missile_left" || low == "missile_right" {
                            model_rack_muzzles = true;
                        } else if !weapon_muzzles.contains(&low) {
                            weapon_muzzles.push(low);
                        }
                    }
                }
                muzzle_count += weapon_muzzles.len();
            }
            if aimer_count > 0 {
                f.push(("AimerCount".into(), aimer_count.to_string()));
            }
            if muzzle_count > 0 && !model_rack_muzzles {
                f.push(("MuzzleCount".into(), muzzle_count.to_string()));
            }
            if let Some(ammo) = s.weapons.iter().find(|w| w.name.is_some()).and_then(|w| w.ammo) {
                f.push(("WeaponAmmo".into(), ammo.to_string()));
            }
            if let Some(keys) = first_aimer_keys {
                f.extend(keys);
            }
            Record { fields: f, file: raw.file.clone(), base: raw.base.clone() }
        })
        .collect();
    (body, seat_records)
}

/// Every record of a content folder, by kind and lowercase class name. The
/// first record of a name wins (a weapon carried by many classes is one
/// class).
#[derive(Clone, Debug, Default)]
pub struct Records {
    pub by: BTreeMap<(Kind, String), Record>,
}

impl Records {
    /// The names of the unit records whose base is one of `bases`, in order.
    pub fn units_of(&self, bases: &[&str]) -> Vec<String> {
        self.by.iter().filter(|((k, _), r)| *k == Kind::Unit && bases.contains(&r.base.as_str())).map(|((_, n), _)| n.clone()).collect()
    }

    pub fn get(&self, kind: Kind, name: &str) -> Option<&Record> {
        self.by.get(&(kind, name.to_ascii_lowercase()))
    }

    pub fn insert(&mut self, kind: Kind, name: &str, record: Record) {
        self.by.entry((kind, name.to_ascii_lowercase())).or_insert(record);
    }

    /// A record's fields from a JSON object: a `properties` list when it has
    /// one (the 2005 class files; a field outside it is the preparation's
    /// own and is skipped), else its own number and text fields.
    pub fn fields_of(object: &serde_json::Map<String, Value>) -> Vec<(String, String)> {
        // Each inherited vehicle declaration has its own chassis and seat
        // sections. Hull scalars never inherit an explicit gunner's turn rate.
        if let Some(sections) = object.get("vehicleSections").and_then(Value::as_array).filter(|s| !s.is_empty()) {
            let mut hull: Vec<_> = sections.iter()
                .filter(|s| s.get("kind").and_then(Value::as_str) == Some("chassis"))
                .filter_map(Value::as_object)
                .flat_map(Self::fields_of)
                .collect();
            // Health can be declared after the last rider. If the body gives
            // none, take the class health before the first debris part.
            if !hull.iter().any(|(k, _)| k.eq_ignore_ascii_case("MaxHealth")) {
                let health = object.get("properties").and_then(Value::as_array).into_iter().flatten()
                    .filter_map(|p| Some((p.get(0)?.as_str()?, p.get(1)?)))
                    .take_while(|(k, _)| !k.eq_ignore_ascii_case("ChunkSection"))
                    .filter(|(k, _)| k.eq_ignore_ascii_case("MaxHealth")).last();
                if let Some((key, value)) = health {
                    if let Some(value) = scalar_text(value) { hull.push((key.into(), value)); }
                }
            }
            return hull;
        }
        if let Some(props) = object.get("properties").and_then(Value::as_array) {
            return props
                .iter()
                .filter_map(|p| {
                    let pair = p.as_array()?;
                    Some((pair.first()?.as_str()?.to_string(), scalar_text(pair.get(1)?)?))
                })
                .collect();
        }
        object
            .iter()
            .filter_map(|(k, v)| {
                Some((k.clone(), scalar_text(v)?))
            })
            .collect()
    }

    /// Walks one JSON document for records, with `kind` the context its top
    /// level is read in.
    pub fn walk(&mut self, value: &Value, kind: Option<Kind>, file: &str) {
        match value {
            Value::Array(items) => {
                for item in items {
                    self.walk(item, kind, file);
                }
            }
            Value::Object(object) => {
                let name = object.get("class").and_then(Value::as_str);
                let is_record = name.is_some() && object.get("base").is_some();
                if let (true, Some(kind), Some(name)) = (is_record, kind, name) {
                    let base = base_of(object);
                    let rec = Record { fields: Self::fields_of(object), file: file.into(), base: base.clone() };
                    if kind == Kind::Unit
                        && object.get("properties").is_some_and(Value::is_array)
                        && matches!(base.as_str(), "hover" | "walker" | "commandwalker" | "flyer")
                    {
                        let (body, seats) = split_swbf2_vehicle(&rec);
                        self.insert(Kind::Unit, name, body);
                        for (i, seat) in seats.into_iter().enumerate() {
                            self.insert(Kind::Seat, &format!("{name}/seat{i}"), seat);
                        }
                    } else {
                        if kind == Kind::Unit && matches!(base.as_str(), "armedbuilding" | "armedbuildingdynamic") {
                            self.insert(Kind::Turret, name, rec.clone());
                        }
                        self.insert(kind, name, rec);
                    }
                }
                for (key, child) in object {
                    let child_kind = match key.as_str() {
                        "units" => Some(Kind::Unit),
                        "weapons" => Some(Kind::Weapon),
                        "ordnance" => Some(Kind::Ordnance),
                        k if k.starts_with("Explosion") => Some(Kind::Explosion),
                        _ if is_record => None,
                        _ => kind,
                    };
                    if child.is_object() || child.is_array() {
                        self.walk(child, child_kind, file);
                    }
                }
            }
            _ => {}
        }
    }

    /// A 2004 map's vehicle classes (`vehicles.json`): `classes`, each named
    /// by its key, its body fields under `settings`, its springs, legs and
    /// seats, plus `spawns` pads.
    pub fn vehicle_classes(&mut self, value: &Value, file: &str) {
        let Some(map) = value.get("classes").and_then(Value::as_object) else { return };
        for (name, class) in map {
            let Some(settings) = class.get("settings").and_then(Value::as_object) else { continue };
            let base = class.get("base").and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase();
            let mut fields = Self::fields_of(settings);
            let seats = class.get("seats").and_then(Value::as_array);
            if let Some(seats) = seats {
                fields.push(("SeatCount".into(), seats.len().to_string()));
                for (i, seat) in seats.iter().enumerate() {
                    let mut sf = seat.get("settings").and_then(Value::as_object).map(Self::fields_of).unwrap_or_default();
                    sf.push(("_seatIndex".into(), i.to_string()));
                    let weapons = seat.get("weapons").and_then(Value::as_array);
                    if let Some(weapons) = weapons {
                        sf.push(("WeaponCount".into(), weapons.len().to_string()));
                        let aimers: usize = weapons
                            .iter()
                            .filter_map(|w| w.get("aimers").and_then(Value::as_array).map(Vec::len))
                            .sum();
                        if aimers > 0 {
                            sf.push(("AimerCount".into(), aimers.to_string()));
                        }
                        if let Some(first_a) = weapons
                            .iter()
                            .filter_map(|w| w.get("aimers").and_then(Value::as_array))
                            .flatten()
                            .next()
                            .and_then(Value::as_object)
                        {
                            sf.extend(Self::fields_of(first_a));
                        }
                    }
                    self.insert(Kind::Seat, &format!("{name}/seat{i}"), Record { fields: sf, file: file.into(), base: base.clone() });
                }
            }
            if let Some(springs) = class.get("springs").and_then(Value::as_array) {
                fields.push(("SpringCount".into(), springs.len().min(6).to_string()));
            }
            if let Some(legs) = class.get("fx").and_then(|f| f.get("legs")).and_then(Value::as_object) {
                if let Some(pairs) = legs.get("pairs").and_then(Value::as_array) {
                    fields.push(("LegPairCount".into(), pairs.len().to_string()));
                }
                if let Some(v) = legs.get("rayLength").and_then(Value::as_f64) {
                    fields.push(("LegRayHitLength".into(), v.to_string()));
                }
                if let Some(v) = legs.get("width").and_then(Value::as_f64) {
                    fields.push(("WalkerWidth".into(), v.to_string()));
                }
                if let Some(v) = legs.get("orientRoll").and_then(Value::as_bool) {
                    fields.push(("WalkerOrientRoll".into(), if v { "1".into() } else { "0".into() }));
                }
            }
            self.insert(Kind::Unit, name, Record { fields, file: file.into(), base });
        }
    }

    /// A 2005 class table (`classes.json`): `entc`, `wpnc`, `ordc` and
    /// `expc`, each a map of records named by `name`. Vehicle classes are
    /// split into body and per-seat records; armed buildings are indexed
    /// under `Kind::Turret` as well.
    pub fn class_table(&mut self, value: &Value, file: &str) {
        for (section, kind) in [("entc", Kind::Unit), ("wpnc", Kind::Weapon), ("ordc", Kind::Ordnance), ("expc", Kind::Explosion)] {
            let Some(map) = value.get(section).and_then(Value::as_object) else { continue };
            for (name, record) in map {
                let Some(object) = record.as_object() else { continue };
                let base = base_of(object);
                let rec = Record { fields: Self::fields_of(object), file: file.into(), base: base.clone() };
                if kind == Kind::Unit && matches!(base.as_str(), "hover" | "walker" | "commandwalker" | "flyer") {
                    let (body, seats) = split_swbf2_vehicle(&rec);
                    self.insert(Kind::Unit, name, body);
                    for (i, seat) in seats.into_iter().enumerate() {
                        self.insert(Kind::Seat, &format!("{name}/seat{i}"), seat);
                    }
                } else {
                    if kind == Kind::Unit && matches!(base.as_str(), "armedbuilding" | "armedbuildingdynamic") {
                        self.insert(Kind::Turret, name, rec.clone());
                    }
                    self.insert(kind, name, rec);
                }
            }
        }
    }
}

fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(u8::from(*b).to_string()),
        _ => None,
    }
}

fn base_of(object: &serde_json::Map<String, Value>) -> String {
    object.get("base").and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase()
}

fn read_json(root: &Path, relative: &str) -> Option<Value> {
    let bytes = std::fs::read(root.join(relative)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn side_dirs(root: &Path) -> Vec<String> {
    let mut sides: Vec<String> = std::fs::read_dir(root.join("sides"))
        .map(|d| d.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    sides.sort();
    sides
}

/// The class records of a 2004 content folder and one of its maps: every
/// side's units with their weapons, ordnance and explosions, the map's
/// vehicles and mounted turrets, its vehicle pads, its command posts
/// (`map:side/post`, each with the map's capture rule) and the teams
/// (`map:side/teamN`) of the mission that fields `side`.
pub fn swbf1(root: &Path, map: &str, side: &str) -> Records {
    let mut records = Records::default();
    for s in side_dirs(root) {
        let file = format!("sides/{s}/units.json");
        if let Some(doc) = read_json(root, &file) {
            records.walk(&doc, None, &file);
        }
    }
    let map_file = format!("maps/{map}/map.json");
    let Some(doc) = read_json(root, &map_file) else { return records };
    if let Ok(entries) = std::fs::read_dir(root.join(format!("maps/{map}/vehicles"))) {
        let mut dirs: Vec<String> = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        dirs.sort();
        for d in dirs {
            let file = format!("maps/{map}/vehicles/{d}/vehicles.json");
            if let Some(v) = read_json(root, &file) {
                records.walk(&v, Some(Kind::Unit), &file);
                records.vehicle_classes(&v, &file);
                for (i, spawn) in v.get("spawns").and_then(Value::as_array).into_iter().flatten().enumerate() {
                    let pname = spawn.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map_or_else(|| format!("pad{i}"), str::to_string);
                    let mut fields = Vec::new();
                    if let Some(t) = spawn.get("respawnTime").and_then(Value::as_f64) {
                        fields.push(("SpawnTime".into(), t.to_string()));
                    }
                    records.insert(Kind::Pad, &format!("{map}:{side}/{pname}"), Record { fields, file: file.clone(), base: String::new() });
                }
            }
        }
    }
    let props_file = format!("maps/{map}/props.json");
    if let Some(props) = read_json(root, &props_file) {
        for inst in props.get("instances").and_then(Value::as_array).into_iter().flatten() {
            if inst.get("base").and_then(Value::as_str) != Some("armedbuilding") {
                continue;
            }
            let Some(class) = inst.get("class").and_then(Value::as_str) else { continue };
            let Some(settings) = inst.get("settings").and_then(Value::as_object) else { continue };
            let mut fields = Records::fields_of(settings);
            if let Some(fp) = settings.get("FirePointName").and_then(Value::as_array) {
                for v in fp {
                    if let Some(s) = v.as_str() {
                        fields.push(("FirePointName".into(), s.to_string()));
                    }
                }
            }
            records.insert(Kind::Turret, class, Record { fields, file: props_file.clone(), base: "armedbuilding".into() });
        }
    }
    let rule = doc.get("commandPost");
    for post in doc.get("commandPosts").and_then(Value::as_array).into_iter().flatten() {
        let Some(name) = post.get("name").and_then(Value::as_str) else { continue };
        let mut fields = Vec::new();
        for key in ["captureTime", "neutralizeTime"] {
            if let Some(v) = rule.and_then(|r| r.get(key)).and_then(Value::as_f64) {
                fields.push((key.to_string(), v.to_string()));
            }
        }
        if let Some(v) = post.get("valueBleed").and_then(Value::as_f64) {
            fields.push(("valueBleed".into(), v.to_string()));
        }
        records.insert(Kind::Post, &format!("{map}:{side}/{name}"), Record { fields, file: map_file.clone(), base: String::new() });
    }
    let missions = doc.get("missions").and_then(Value::as_object);
    let fielding = missions.into_iter().flatten().find(|(_, m)| {
        m.get("mission").and_then(|m| m.get("sides")).and_then(Value::as_array).is_some_and(|s| s.iter().any(|x| x.as_str() == Some(side)))
    });
    if let Some((_, mission)) = fielding {
        for (team, desc) in mission.get("mission").and_then(|m| m.get("teams")).and_then(Value::as_object).into_iter().flatten() {
            let mut fields = Vec::new();
            if let Some(v) = desc.get("reinforcements").and_then(Value::as_f64) {
                fields.push(("reinforcements".into(), v.to_string()));
            }
            for pair in desc.get("bleed").and_then(Value::as_array).into_iter().flatten() {
                let at = |j: usize| pair.as_array().and_then(|p| p.get(j)).and_then(Value::as_f64);
                if let (Some(below), Some(rate)) = (at(0), at(1)) {
                    fields.push((format!("bleed below {below}"), rate.to_string()));
                }
            }
            records.insert(Kind::Team, &format!("{map}:{side}/team{team}"), Record { fields, file: map_file.clone(), base: String::new() });
        }
    }
    records
}

/// The class records of every side of a 2005 content folder (its
/// `.content` folder): units and class tables.
pub fn swbf2_sides(root: &Path) -> Records {
    let mut records = Records::default();
    for s in side_dirs(root) {
        let file = format!("sides/{s}/units.json");
        if let Some(doc) = read_json(root, &file) {
            records.walk(&doc, None, &file);
        }
        let file = format!("sides/{s}/classes.json");
        if let Some(doc) = read_json(root, &file) {
            records.class_table(&doc, &file);
        }
    }
    records
}

/// Adds a 2005 map's class table, vehicle pads (`map/pad`) and command posts
/// (`map/post`) of the mission `script` (its own layers, as the map's
/// `missions` entry lists them, then the map's base objects).
pub fn swbf2_map(records: &mut Records, root: &Path, map: &str, script: &str) {
    let file = format!("maps/{map}/classes.json");
    if let Some(doc) = read_json(root, &file) {
        records.class_table(&doc, &file);
    }
    let map_file = format!("maps/{map}/map.json");
    let Some(doc) = read_json(root, &map_file) else { return };
    let layers: Vec<&str> = doc
        .get("missions")
        .and_then(|m| m.get(script))
        .and_then(|m| m.get("layers"))
        .and_then(Value::as_array)
        .map(|l| l.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    for part in std::iter::once(&doc).chain(layers.iter().filter_map(|l| doc.get("layers")?.get(l))) {
        for placed in part.get("placedObjects").and_then(Value::as_array).into_iter().flatten() {
            let (Some(name), Some(class)) = (placed["name"].as_str(), placed["class"].as_str()) else { continue };
            let Some(def) = doc["classes"].get(class).and_then(Value::as_object) else { continue };
            let mut fields = Records::fields_of(def);
            if let Some(instance) = placed.as_object() {
                fields.extend(Records::fields_of(instance));
            }
            if base_of(def) == "armedbuilding" || fields.iter().any(|(k, _)| k.eq_ignore_ascii_case("PilotType")) {
                records.insert(Kind::Turret, &format!("{map}/{name}"), Record { fields, file: map_file.clone(), base: class.into() });
            }
        }
    }
    let mut posts: Vec<&Value> = Vec::new();
    let mut placed: Vec<&Value> = Vec::new();
    for layer in &layers {
        let lobj = doc.get("layers").and_then(|l| l.get(*layer));
        posts.extend(lobj.and_then(|l| l.get("commandPosts")).and_then(Value::as_array).into_iter().flatten());
        placed.extend(lobj.and_then(|l| l.get("placedObjects")).and_then(Value::as_array).into_iter().flatten());
    }
    posts.extend(doc.get("commandPosts").and_then(Value::as_array).into_iter().flatten());
    placed.extend(doc.get("placedObjects").and_then(Value::as_array).into_iter().flatten());
    for obj in placed {
        let Some(name) = obj.get("name").and_then(Value::as_str) else { continue };
        let Some(map_obj) = obj.as_object() else { continue };
        let class = obj.get("class").and_then(Value::as_str).unwrap_or("");
        if !class.to_ascii_lowercase().contains("vehicle_spawn") && !class.to_ascii_lowercase().contains("vehiclespawn") {
            continue;
        }
        records.insert(Kind::Pad, &format!("{map}/{name}"), Record { fields: Records::fields_of(map_obj), file: map_file.clone(), base: String::new() });
    }
    for post in posts {
        let Some(name) = post.get("name").and_then(Value::as_str) else { continue };
        let mut fields = Vec::new();
        let class = post.get("class").and_then(Value::as_str).and_then(|c| records.get(Kind::Unit, c).cloned());
        for (key, from) in [("captureTime", "CaptureTime"), ("neutralizeTime", "NeutralizeTime")] {
            if let Some(v) = class.as_ref().and_then(|c| c.number(from)) {
                fields.push((key.to_string(), v.to_string()));
            }
        }
        if let Some(placed) = post.as_object() {
            fields.extend(Records::fields_of(placed).into_iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("CaptureTime") || k.eq_ignore_ascii_case("NeutralizeTime")));
        }
        if let Some(v) = post.get("valueBleed").and_then(Value::as_f64) {
            fields.push(("valueBleed".into(), v.to_string()));
        }
        let file = match &class {
            Some(c) => format!("{map_file}, {}", c.file),
            None => map_file.clone(),
        };
        records.insert(Kind::Post, &format!("{map}/{name}"), Record { fields, file, base: String::new() });
    }
}

fn weapon_value(record: &Record, key: &str) -> Option<f64> {
    let (key, tier) = match key.split_once(" charge ") {
        Some((key, tier)) => (key, tier.parse::<usize>().ok()?),
        None => (key, 0),
    };
    let mut base = None;
    let mut current = 0;
    let mut authored = None;
    for (name, raw) in &record.fields {
        if name.eq_ignore_ascii_case("NextCharge") {
            current += 1;
            if current > tier { break; }
        } else if name.eq_ignore_ascii_case(key) {
            if current == 0 { base = number(raw); }
            if current == tier { authored = number(raw); }
        }
    }
    authored.or(base)
}

fn turret_limit(record: &Record, space: bool, key: &str, upper: bool) -> Option<f64> {
    let pair = |name| {
        let mut words = record.text(name)?.split_ascii_whitespace();
        let a = number(words.next()?)?;
        let b = number(words.next()?)?;
        Some((a.min(b), a.max(b)))
    };
    let (lo, hi) = match key {
        "YawLimits" | "AimerYawLimits" | "AimerPitchLimits" => pair(key)?,
        "PitchLimits" if !space => {
            let (lo, hi) = pair(key)?;
            (-hi, -lo)
        }
        "PitchLimits" => {
            // Seat pitch is positive down. Aimer pitch is positive up.
            let seat = pair(key).map(|(lo, hi)| (-hi, -lo));
            match (seat, pair("AimerPitchLimits")) {
                (Some((a, b)), Some((c, d))) if a.max(c) <= b.min(d) => (a.max(c), b.min(d)),
                (Some(s), _) | (None, Some(s)) => s,
                (None, None) => return None,
            }
        }
        _ => return None,
    };
    Some(if upper { hi } else { lo })
}

fn health_type_code(text: &str) -> Option<f64> {
    Some(match text.trim().to_ascii_lowercase().as_str() {
        "person" => 0.0,
        "animal" => 1.0,
        "droid" => 2.0,
        "vehicle" => 3.0,
        "building" => 4.0,
        _ => return None,
    })
}

/// The data's value for a live key. Most keys are the game's own field
/// names; these read otherwise:
/// - a 2004 soldier's acceleration is spelled `Acceleraton` in the game's
///   files; a 2005 class may name `Acceleration` (any case) instead;
/// - a 2005 emitter has separate uncharged and fully charged damage;
/// - a ground vehicle's turn rate is its `TurnRate`, else `MaxTurnSpeed`;
/// - a turret or turret-seat's `PitchLimits` are down-positive in data and
///   converted to up-positive degrees `[-b, -a]` for comparison;
/// - `ControlSpeed <posture> <axis>` is read from the class's
///   `ControlSpeed` rows for that posture, in order, each row replacing the
///   numbers it gives; none means the data states nothing;
/// - a saber's `NumDamageEdges` is its first; `Edge<i> Length` / `Width` is
///   the last `LightSaberLength` or `DamageEdgeLength` (`...Width`) after the
///   fire point that opens edge i (`FirePointName`, `OffhandFirePointName`
///   or `AttachedFirePoint`, in order); the game writes both names to the
///   same edge and ignores one before any fire point.
pub fn value(record: &Record, family: Family, area: &str, key: &str) -> Option<f64> {
    if area == "melee" {
        if key == "NumDamageEdges" {
            return record.all(key).first().copied().and_then(number);
        }
        if let Some(rest) = key.strip_prefix("Edge") {
            let (index, what) = rest.split_once(' ')?;
            let index: usize = index.parse().ok()?;
            let names: [&str; 2] = match what {
                "Length" => ["LightSaberLength", "DamageEdgeLength"],
                "Width" => ["LightSaberWidth", "DamageEdgeWidth"],
                _ => return None,
            };
            let mut edge: Option<usize> = None;
            let mut found = None;
            for (k, v) in &record.fields {
                if ["FirePointName", "OffhandFirePointName", "AttachedFirePoint"].iter().any(|f| k.eq_ignore_ascii_case(f)) {
                    edge = Some(edge.map_or(0, |e| e + 1));
                } else if edge == Some(index) && names.iter().any(|n| k.eq_ignore_ascii_case(n)) {
                    found = number(v).or(found);
                }
            }
            return found;
        }
    }
    if let Some(rest) = key.strip_prefix("ControlSpeed ") {
        let mut words = rest.split(' ');
        let (posture, axis) = (words.next()?, words.next()?);
        let at = ["forward", "strafe", "turn"].iter().position(|a| *a == axis)?;
        let mut found = None;
        for row in record.all("ControlSpeed") {
            let mut w = row.split_ascii_whitespace();
            if !w.next().is_some_and(|p| p.eq_ignore_ascii_case(posture)) {
                continue;
            }
            for (i, word) in w.enumerate() {
                let Ok(v) = word.parse::<f64>() else { break };
                if i == at {
                    found = Some(v);
                }
            }
        }
        return found;
    }
    match (family, area, key) {
        (Family::Swbf1, "soldier", "Acceleration") => record.number("Acceleraton"),
        (Family::Swbf2, "soldier", "Acceleration") => record.number("Acceleration").or_else(|| record.number("Acceleraton")),
        (Family::Swbf2, "weapon", key) => weapon_value(record, key),
        (Family::Swbf2, "ordnance", "Damage") if record.base != "emitterordnance" => record.fields.iter().rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("Damage") || k.eq_ignore_ascii_case("MaxDamage")).and_then(|(_, raw)| number(raw)),
        (Family::Swbf2, "space craft", "Acceleration") => record.number("Acceleraton").or_else(|| record.number("Acceleration")),
        (Family::Swbf2, "turret" | "ground turret", key) if key.ends_with(" min") || key.ends_with(" max") => {
            let (name, bound) = key.split_once(' ')?;
            turret_limit(record, area == "turret", name, bound == "max")
        }
        (_, "soldier", "NoEnterVehicles") => record.number("NoEnterVehicles").map(|v| if v != 0.0 { 1.0 } else { 0.0 }),
        (_, "vehicle", "TurnRate") => record.number("TurnRate").or_else(|| record.number("MaxTurnSpeed")),
        (_, "vehicle", "HealthType") => record.text("HealthType").and_then(health_type_code),
        (_, "vehicle", "Repairable") => record.text("HealthType").and_then(health_type_code).map(|c| if c == 3.0 { 1.0 } else { 0.0 }),
        (_, "vehicle", "HitLocation") => record.text("HitLocation").and_then(|s| s.split_ascii_whitespace().last()?.parse::<f64>().ok().filter(|v| v.is_finite())),
        (_, "seat", "PitchLimitMin") => {
            let [a, b] = record.text("PitchLimits").and_then(pair)?;
            let idx = record.number("_seatIndex").unwrap_or(0.0);
            Some(if idx > 0.0 { -b } else { a })
        }
        (_, "seat", "PitchLimitMax") => {
            let [a, b] = record.text("PitchLimits").and_then(pair)?;
            let idx = record.number("_seatIndex").unwrap_or(0.0);
            Some(if idx > 0.0 { -a } else { b })
        }
        (_, "seat", "YawLimitMin") => record.text("YawLimits").and_then(pair).map(|p| p[0]),
        (_, "seat", "YawLimitMax") => record.text("YawLimits").and_then(pair).map(|p| p[1]),
        (_, "seat", "AimerPitchLimitMin") => record.text("AimerPitchLimits").and_then(pair).map(|p| p[0]),
        (_, "seat", "AimerPitchLimitMax") => record.text("AimerPitchLimits").and_then(pair).map(|p| p[1]),
        (_, "seat", "AimerYawLimitMin") => record.text("AimerYawLimits").and_then(pair).map(|p| p[0]),
        (_, "seat", "AimerYawLimitMax") => record.text("AimerYawLimits").and_then(pair).map(|p| p[1]),
        (_, "seat", "RiderShown") => {
            let has = record.text("Pilot9Pose").is_some_and(|s| !s.is_empty()) || record.text("PilotAnimation").is_some_and(|s| !s.is_empty());
            Some(if has { 1.0 } else { 0.0 })
        }
        (_, "seat", "IsPilotExposed") => record.number("IsPilotExposed").map(|v| if v != 0.0 { 1.0 } else { 0.0 }),
        (_, "mounted turret", "PitchLimitMin") => record.text("PitchLimits").and_then(pair).map(|p| -p[1]),
        (_, "mounted turret", "PitchLimitMax") => record.text("PitchLimits").and_then(pair).map(|p| -p[0]),
        (_, "mounted turret", "YawLimitMin") => record.text("YawLimits").and_then(pair).map(|p| p[0]),
        (_, "mounted turret", "YawLimitMax") => record.text("YawLimits").and_then(pair).map(|p| p[1]),
        // The 2005 gun turns where its aimer's limits and its seat's view (down-positive) both allow
        // (c7-spaceguns, PROVEN from the 2005 game).
        (Family::Swbf2, "mounted turret", "AimerPitchLimitMin" | "AimerPitchLimitMax") => {
            let aimer = record.text("AimerPitchLimits").and_then(pair)?;
            let view = record.text("PitchLimits").and_then(pair).map_or([-45.0, 45.0], |p| [-p[1], -p[0]]);
            let (low, high) = (aimer[0].max(view[0]), aimer[1].min(view[1]));
            let [low, high] = if low <= high { [low, high] } else { aimer };
            Some(if key == "AimerPitchLimitMin" { low } else { high })
        }
        (_, "mounted turret", "AimerPitchLimitMin") => record.text("AimerPitchLimits").and_then(pair).map(|p| p[0]),
        (_, "mounted turret", "AimerPitchLimitMax") => record.text("AimerPitchLimits").and_then(pair).map(|p| p[1]),
        (_, "mounted turret", "AimerYawLimitMin") => record.text("AimerYawLimits").and_then(pair).map(|p| p[0]),
        (_, "mounted turret", "AimerYawLimitMax") => record.text("AimerYawLimits").and_then(pair).map(|p| p[1]),
        (_, "mounted turret", "SelfPiloted") => record.text("PilotType").map(|s| if s.eq_ignore_ascii_case("self") { 1.0 } else { 0.0 }),
        (_, "mounted turret", "RiderShown") => {
            let has = record.text("Pilot9Pose").is_some_and(|s| !s.is_empty()) || record.text("PilotAnimation").is_some_and(|s| !s.is_empty());
            Some(if has { 1.0 } else { 0.0 })
        }
        (_, "mounted turret", "IsPilotExposed") => record.number("IsPilotExposed").map(|v| if v != 0.0 { 1.0 } else { 0.0 }),
        (_, "mounted turret", "MuzzleCount") => {
            let count = record.fields.iter().filter(|(k, v)| is_fire_point(k) && !v.is_empty()).count();
            (count > 0).then_some(count as f64)
        }
        _ => record.number(key),
    }
}

/// Which game a table belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Family {
    Swbf1,
    Swbf2,
}

impl Family {
    pub fn year(self) -> &'static str {
        match self {
            Family::Swbf1 => "2004",
            Family::Swbf2 => "2005",
        }
    }
}
