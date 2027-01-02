//! Cold definitions and borrowed own-player weapon checkpoints. All replay
//! behavior remains in ClientPrediction; this host only packs generated rows.
use bfe_content::{defs::Defs, Value};
use bfe_sim::{
    client::ClientPrediction,
    gen::{ClientValueKind as Tag, Weapon},
    prediction::corrections::{own_weapons, restore_arsenal_weapon},
    store::DefId,
};
// configure serializes authored definitions once. Preserve
// property order and IEEE values instead of passing them through JSON again.
pub(super) fn value(v: &Value, out: &mut Vec<f64>) {
    match v {
        Value::Null => out.push(Tag::Null as u8 as f64),
        Value::Bool(b) => out.push(if *b { Tag::True } else { Tag::False } as u8 as f64),
        Value::Number(n) => out.extend([Tag::Number as u8 as f64, *n]),
        Value::String(s) => {
            out.push(Tag::String as u8 as f64);
            text(s, out);
        }
        Value::Array(a) => {
            out.extend([Tag::Array as u8 as f64, a.len() as f64]);
            for v in a.iter() {
                value(v, out);
            }
        }
        Value::Object(o) => {
            out.push(Tag::Object as u8 as f64);
            let fields = o.entries().collect::<Vec<_>>();
            out.push(fields.len() as f64);
            for (k, v) in fields {
                text(k, out);
                value(v, out);
            }
        }
    }
}
fn text(s: &str, out: &mut Vec<f64>) {
    out.push(s.encode_utf16().count() as f64);
    out.extend(s.encode_utf16().map(|c| c as f64));
}
// Arsenal checkpoints contain only differences from each weapon's initial
// state. Keep those initial rows beside the class-to-slot table: restoring a
// checkpoint against another class's defaults would silently change ammo,
// heat and reload progress even when both classes name the same weapon.
// These records are prerequisites, not an independently advanced arsenal.
#[derive(Clone, Default)]
struct ClassArsenal {
    /// Starting weapons in authored slot order: (wire registry id, index in `Arsenal::initial`).
    slots: Vec<(u16, usize)>,
    /// All weapons of the class (starting and award), keyed by wire weapon registry id.
    by_id: Vec<(u16, usize)>,
}

impl ClassArsenal {
    fn resolve(&self, slot: usize, id: u16) -> Option<usize> {
        if id != 0 {
            self.slots
                .get(slot)
                .filter(|&&(reg, _)| reg == id)
                .map(|&(_, at)| at)
                .or_else(|| self.by_id.iter().find(|&&(reg, _)| reg == id).map(|&(_, at)| at))
                .or_else(|| self.slots.get(slot).map(|&(_, at)| at))
        } else {
            self.slots.get(slot).map(|&(_, at)| at)
        }
    }
}

// A wire class name can occur on several sides with different loadouts and
// movement. Match the first side chosen by the server's bodies::prepare.
pub(super) fn player_classes(defs: &Defs) -> impl Iterator<Item = &bfe_content::defs::ClassDef> {
    let mut seen = std::collections::HashSet::new();
    defs.classes.iter().filter(move |class| seen.insert(class.name))
}

pub struct Arsenal {
    initial: Vec<Weapon>,
    classes: Vec<ClassArsenal>,
    pub rows: Vec<Weapon>,
    pub selected: [f64; 2],
    pub zoom: f64,
    pub kick: [f64; 3],
}
impl Arsenal {
    pub fn new(defs: &Defs, owner: &mut ClientPrediction) -> Result<Self, String> {
        let mut initial = Vec::new();
        let mut words = Vec::new();
        for (i, w) in defs.weapons.iter().enumerate() {
            words.clear();
            words.push((i + 1) as f64);
            value(&w.record, &mut words);
            owner.configure_weapon(&words).map_err(str::to_string)?;
            initial.push(owner.initial_weapon(DefId((i + 1) as u32)).ok_or("weapon definition not installed")?);
        }
        let mut classes = vec![ClassArsenal::default(); defs.registry.classes.len() + 1];
        for c in player_classes(defs) {
            if let Some(id) = c.registry_id {
                let slots = c.weapons.iter().map(|&at| (defs.weapons[at].registry_id.unwrap_or(0), at)).collect();
                let by_id = c
                    .weapons
                    .iter()
                    .chain(&c.award_weapons)
                    .filter_map(|&at| defs.weapons[at].registry_id.map(|reg| (reg, at)))
                    .collect();
                classes[id as usize] = ClassArsenal { slots, by_id };
            }
        }
        Ok(Self { initial, classes, rows: Vec::with_capacity(32), selected: [0.; 2], zoom: 0., kick: [0.; 3] })
    }
    // Wire ids identify weapon names, and class definitions identify the actual
    // authored weapon (including class-specific ammunition and 2005 award swaps).
    // restorePrediction validates the entire own-player envelope first. The
    // borrowed spans below then restore each weapon in authored slot order.
    // No JSON object, payload Vec or facade survives this observation.
    // The canonical correction parser supplies the defaults and field rules.
    pub fn restore(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
        let (head, weapons) = own_weapons(bytes)?;
        let class = self.classes.get(head.class_id as usize).ok_or("unknown own arsenal class")?;
        self.rows.clear();
        for (slot, entry) in weapons.enumerate() {
            let entry = entry?;
            if slot >= 32 {
                return Err("own arsenal exceeds reservation");
            }
            let at = class.resolve(slot, entry.id).ok_or("own arsenal slot mismatch")?;
            let initial = self.initial.get(at).ok_or("missing own weapon definition")?;
            self.rows.push(restore_arsenal_weapon(entry.payload.get(bytes).ok_or("truncated own weapon")?, initial)?);
        }
        self.selected = head.selected.map(|n| n as f64);
        self.zoom = head.zoom_step as f64;
        self.kick = head.kick;
        Ok(())
    }
    pub fn write(&self, out: &mut Vec<f64>) -> (u32, u32) {
        let at = out.len();
        out.push(self.rows.len() as f64);
        let mut heap = Vec::new();
        for w in &self.rows {
            let row = out.len();
            out.resize(row + Weapon::WORDS, 0.);
            w.put(&mut out[row..], &mut heap);
        }
        out.extend([self.selected[0], self.selected[1], self.zoom, 0.]);
        (at as u32, (out.len() - at) as u32)
    }
}

// MountedWeaponPrediction resolves a lease once per display frame. Definitions
// are admitted while loading; correction spans supply mutable weapon state.
// A seat's weapon definition order is independent of its wire class id.
// Vehicle entries and armed buildings can share a weapon class but retain
// different mutable barrels and timers. Qualified leases select this table;
// a registry index alone cannot select the current occupant's continuation.
struct Seat {
    kind: u8,
    class: usize,
    index: usize,
    definitions: Vec<Weapon>,
    tow: [bool; 2],
}
impl Seat {
    fn suppressed_tows(&self, fields: &super::publications::Publications, id: u32, generation: u32) -> [bool; 2] {
        if self.tow.contains(&true) && fields.tow_attached(id, generation) { self.tow } else { [false; 2] }
    }
}
pub struct Mounted {
    seats: Vec<Seat>,
    pub rows: Vec<Weapon>,
    barrels: [f64; 2],
    suppressed_tows: [bool; 2],
}
impl Mounted {
    // `buildings`: the props.json instances that are live buildings, in the
    // order a turret record counts them (online/turrets.rs).
    pub fn new(defs: &Defs, owner: &mut ClientPrediction, only: Option<usize>, buildings: &[usize]) -> Result<Self, String> {
        let mut seats = Vec::new();
        let mut id = defs.weapons.len() + 1;
        let mut words = Vec::new();
        for vehicle in &defs.vehicles {
            let Some(class) = vehicle.registry_id else {
                continue;
            };
            if only.is_some_and(|wanted| wanted != class as usize) {
                id += vehicle.seats.iter().map(|s| s.weapons.iter().filter(|w| w.get("def").is_some()).count()).sum::<usize>();
                continue;
            }
            for (index, seat) in vehicle.seats.iter().enumerate() {
                let mut definitions = Vec::new();
                let mut tow = [false; 2];
                for weapon in &seat.weapons {
                    let Some(def) = weapon.get("def") else {
                        continue;
                    };
                    words.clear();
                    words.push(id as f64);
                    value(def, &mut words);
                    owner.configure_weapon(&words).map_err(str::to_string)?;
                    // Same per-weapon check as the world's firing_birth.
                    if let Some(slot) = tow.get_mut(definitions.len()) {
                        *slot = def.get("ordnance").and_then(|o| o.get("base")).and_then(Value::as_str) == Some("towcable");
                    }
                    definitions.push(owner.initial_weapon(DefId(id as u32)).ok_or("missing mounted definition")?);
                    id += 1;
                }
                seats.push(Seat { kind: 3, class: class as usize, index, definitions, tow });
            }
        }
        if only.is_none() {
            for prop in &defs.props {
                if prop.base.map(|name| defs.names.text(name)) != Some("armedbuilding") {
                    continue;
                }
                let Some(def) = prop.record.get("weapon").filter(|w| w.truthy()) else {
                    continue;
                };
                words.clear();
                words.push(id as f64);
                value(def, &mut words);
                owner.configure_weapon(&words).map_err(str::to_string)?;
                let weapon = owner.initial_weapon(DefId(id as u32)).ok_or("missing turret definition")?;
                id += 1;
                // A turret no record can name still takes its weapon's id.
                let building = buildings.iter().position(|source| *source == prop.index).unwrap_or(usize::MAX);
                seats.push(Seat { kind: 4, class: building, index: 0, definitions: vec![weapon], tow: [false; 2] });
            }
        }
        Ok(Self { seats, rows: Vec::with_capacity(2), barrels: [0.; 2], suppressed_tows: [false; 2] })
    }
    pub fn restore(&mut self, receiver: &super::receiver::Receiver) -> Result<(), &'static str> {
        use bfe_presentation::network_layout::{net_kind as k, net_record as r};
        self.rows.clear();
        let bytes = &receiver.checkpoint[..receiver.checkpoint_length];
        let Some(mount) = bfe_sim::prediction::corrections::own_mounted(bytes)? else {
            return Ok(());
        };
        let kind = if mount.mode == 3 { k::TURRET } else { k::VEHICLE };
        let Some(entity) = receiver
            .active()
            .find(|row| row[r::KIND] == kind as f64 && row[r::ID] == mount.id as f64 && row[r::GENERATION] == mount.generation as f64)
        else {
            return Ok(());
        };
        let class = entity[if mount.mode == 3 { r::BUILDING } else { r::CLASS_ID }] as usize;
        let Some(seat) = self
            .seats
            .iter()
            .find(|seat| seat.kind == if mount.mode == 3 { 4 } else { 3 } && seat.class == class && seat.index == mount.index as usize)
        else {
            return Ok(());
        };
        self.suppressed_tows = seat.suppressed_tows(&receiver.publications, mount.id, mount.generation);
        for (i, entry) in mount.weapons[..mount.weapon_count].iter().enumerate() {
            let initial = seat.definitions.get(i).ok_or("mounted arsenal slot mismatch")?;
            let payload = bytes.get(entry.offset..entry.offset + entry.length).ok_or("truncated mounted weapon")?;
            self.rows.push(restore_arsenal_weapon(payload, initial)?);
            self.barrels[i] = entry.barrel;
        }
        Ok(())
    }
    // MountedWeaponPrediction packs one arsenal and one mount row per gun.
    // Offsets refer to the retained frame bank, so the prediction owner can
    // borrow all weapons and commands in one call. Empty optional heaps here
    // hold no dynamic fields; generated Weapon and ClientMount are fixed rows.
    pub fn write(&self, out: &mut Vec<f64>, active: bool) -> (u32, u32, u32, u32) {
        // Landed craft keep their checkpoint rows for display while the
        // prediction packet omits them, preserving Vehicle.fireSeat's freeze.
        let rows = if active { self.rows.as_slice() } else { &[] };
        let at = out.len();
        out.push(rows.len() as f64);
        let mut heap = Vec::new();
        for weapon in rows {
            let at = out.len();
            out.resize(at + Weapon::WORDS, 0.);
            weapon.put(&mut out[at..], &mut heap);
        }
        out.extend([0., 0., 0., rows.len() as f64]);
        out.extend_from_slice(&self.barrels[..rows.len()]);
        let len = out.len() - at;
        let mounts = out.len();
        // Fire points are discovered on the rig, including descendant
        // markers absent from the authored weapon. Advance the local cursor
        // for every gun. Markerless guns ignore it, and the next checkpoint
        // always restores the authoritative count.
        for &tow in &self.suppressed_tows[..rows.len()] {
            let at = out.len();
            out.resize(at + bfe_sim::gen::ClientMount::WORDS, 0.);
            bfe_sim::gen::ClientMount { advance: true, tow }.put(&mut out[at..], &mut heap);
        }
        (at as u32, len as u32, mounts as u32, rows.len() as u32)
    }
}

/// A launch names its owner and round, but not the gun. When the exact
/// same definition also leaves a soldier's or mounted gun, leave it to
/// that gun's usual presentation, even after the pilot has handed back.
pub(super) fn recon_round(defs: &Defs, gun: &Value) -> Option<usize> {
    let round = gun.get("ordnance")?;
    let id = defs.registry.definitions().position(|(_, d)| d.same(round))? + 1;
    let shared = |weapon: &Value| {
        let charges = weapon.get("charges").and_then(Value::as_array).unwrap_or_default();
        std::iter::once(weapon).chain(charges).any(|w| w.get("ordnance").is_some_and(|o| o.same(round)))
    };
    if defs.weapons.iter().any(|w| shared(&w.record)) || mounted_weapon_defs(defs).into_iter().any(shared) {
        return None;
    }
    Some(id)
}

/// Every mounted weapon's authored definition in the order `Mounted::new`
/// ids them: a vehicle's seats in order (vehicles the wire cannot name take
/// no id), then the armed buildings. The battle's weapon list continues at
/// `defs.weapons.len()` with these, which is how a predicted mounted shot's
/// weapon (its definition id minus one) finds its drawn round.
pub fn mounted_weapon_defs(defs: &Defs) -> Vec<&Value> {
    let mut out = Vec::new();
    for vehicle in &defs.vehicles {
        if vehicle.registry_id.is_none() {
            continue;
        }
        for seat in &vehicle.seats {
            for weapon in &seat.weapons {
                if let Some(def) = weapon.get("def") {
                    out.push(def);
                }
            }
        }
    }
    for prop in &defs.props {
        if prop.base.map(|name| defs.names.text(name)) != Some("armedbuilding") {
            continue;
        }
        if let Some(def) = prop.record.get("weapon").filter(|w| w.truthy()) {
            out.push(def);
        }
    }
    out
}

#[cfg(test)]
mod mounted_display_tests {
    use super::*;

    #[test]
    fn frozen_prediction_packet_retains_checkpoint_weapons_for_the_hud() {
        let weapon = Weapon {
            clip: 0.75,
            timer: 0.25,
            ..Default::default()
        };
        let mounted = Mounted {
            seats: vec![],
            rows: vec![weapon.clone()],
            barrels: [0.; 2],
            suppressed_tows: [false; 2],
        };
        let mut words = Vec::new();
        let (at, _, _, count) = mounted.write(&mut words, false);
        assert_eq!(words[at as usize], 0.);
        assert_eq!(count, 0);
        assert_eq!(mounted.rows, [weapon.clone()]);
        // Takeoff restores prediction from the same preserved checkpoint,
        // including heat/reload timers and ammunition shown while landed.
        words.clear();
        let (at, _, mounts, count) = mounted.write(&mut words, true);
        assert_eq!(count, 1);
        assert_eq!(Weapon::take(&words[at as usize + 1..], &[]), weapon);
        assert!(bfe_sim::gen::ClientMount::take(&words[mounts as usize..], &[]).advance);
    }

    #[test]
    fn attached_tow_suppresses_only_its_launcher_until_release() {
        use bfe_content::defs::{SeatDef, VehicleClassDef};
        use bfe_presentation::network_layout::{net_kind as k, net_record as r};
        use bfe_sim::gen::{ClientAction, ClientCommand, ClientFrame, ClientMode, ClientResult, ClientShot};
        use super::super::publications::Publications;

        let mut defs = Defs::default();
        let gun = |base| bfe_content::json::parse(&format!(
            r#"{{"def":{{"base":"cannon","ShotDelay":0.05,"ordnance":{{"base":"{base}"}}}}}}"#
        )).unwrap();
        defs.vehicles.push(VehicleClassDef {
            name: defs.names.intern("speeder"), base: None, model: None, record: Value::Null, template: None,
            seats: vec![SeatDef { name: None, record: Value::Null, weapons: vec![gun("bolt"), gun("towcable")], weapon_ids: vec![] }],
            registry_id: Some(4),
        });
        let mut owner = ClientPrediction::default();
        owner.configure_actor(&[0.]).unwrap();
        let mut mounted = Mounted::new(&defs, &mut owner, Some(4), &[]).unwrap();
        mounted.rows.clone_from(&mounted.seats[0].definitions);
        let mut collision = bfe_sim::collision::CollisionOwner::new();
        let mut fire = |fields: &Publications, tick: f64| {
            mounted.suppressed_tows = mounted.seats[0].suppressed_tows(fields, 9, 3);
            let mut words = vec![0.; ClientFrame::WORDS];
            let (weapons_at, weapons_words, mounts_at, mounts_count) = mounted.write(&mut words, true);
            let commands_at = words.len();
            words.resize(commands_at + ClientCommand::WORDS, 0.);
            let held = bfe_sim::client::PRIMARY | bfe_sim::client::SECONDARY;
            ClientCommand {
                generation: 2., tick, sequence: tick, sent: true, held,
                actions: (1 << ClientAction::FirePrimary as u8) | (1 << ClientAction::FireSecondary as u8),
                ..Default::default()
            }.put(&mut words[commands_at..], &mut Vec::new());
            ClientFrame {
                mode: ClientMode::Mounted, epoch: 1., identity: 1., generation: 2., source: -1.,
                authority_tick: tick - 1., ignored: -1., weapons_at, weapons_words, mounts_at, mounts_count,
                commands_at: commands_at as u32, commands_count: 1, held, ..Default::default()
            }.put(&mut words, &mut Vec::new());
            owner.predict_session(&words, &mut collision.state).unwrap();
            let result = ClientResult::take(&owner.output, &[]);
            owner.output[result.shots_at as usize..].as_chunks::<{ ClientShot::WORDS }>().0.iter()
                .take(result.shots_count as usize).map(|row| ClientShot::take(row, &[]).weapon).collect::<Vec<_>>()
        };

        let mut fields = Publications::default();
        let mut summary = [0.; r::STRIDE];
        summary[r::KIND] = f64::from(k::SUMMARY);
        summary[r::SCHEMA] = 8.;
        summary[r::ID] = 300009.;
        summary[r::GENERATION] = 3.;
        fields.push(&summary, br#"[9,21,4,[1,2,3],"left",0,0]"#);
        // The gunner enters after the frame that delivered the attachment.
        fields.clear();
        assert_eq!(fire(&fields, 101.), [0]);
        assert!(fire(&fields, 101.).is_empty());
        fields.push(&summary, br#"[9,0,0,[0,0,0],"",0,0]"#);
        assert_eq!(fire(&fields, 113.), [0, 1]);
    }

    #[test]
    fn a_shared_class_keeps_the_first_sides_weapon_slots() {
        use bfe_content::defs::{ClassDef, WeaponDef};
        let mut defs = Defs::default();
        defs.registry.classes.push("trooper".into());
        let name = defs.names.intern("trooper");
        for (owner, (side, slots)) in [("first", 2), ("second", 1)].into_iter().enumerate() {
            let start = defs.weapons.len();
            for slot in 0..slots {
                defs.weapons.push(WeaponDef {
                    owner, slot, class: None, base: None, geometry: None, muzzle: None, item: None,
                    record: bfe_content::json::parse("{}").unwrap(), registry_id: Some((slot + 1) as u16),
                });
            }
            defs.classes.push(ClassDef {
                name, side: defs.names.intern(side), base: None, record: Value::Null, body: None, clips: None,
                walker_clips: None, weapons: (start..defs.weapons.len()).collect(), award_weapons: vec![],
                drops: vec![], getup_time: 0., dive_time: 0., droideka_guns: vec![], registry_id: Some(1),
            });
        }
        let arsenal = Arsenal::new(&defs, &mut ClientPrediction::default()).unwrap();
        assert_eq!(arsenal.classes[1].resolve(0, 1), Some(0));
        assert_eq!(arsenal.classes[1].resolve(1, 2), Some(1));
    }

    #[test]
    fn a_restored_cutter_shared_by_two_classes_reports_the_players_own_entry() {
        use super::super::replay::{restored_repair_in, History};
        use bfe_content::defs::{ClassDef, WeaponDef};
        use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientHeld, ClientLook};
        // Two pilot classes share cutter registry id 5: first at def 1,
        // second at def 3. The player is the second sharer.
        let mut defs = Defs::default();
        defs.registry.classes.extend(["pilot_a".into(), "pilot_b".into()]);
        let cutter = r#"{"base":"repair","channel":1,"ShotDelay":0.5}"#;
        for (owner, (name, side, registry_id)) in [("pilot_a", "a", 1u16), ("pilot_b", "b", 2)].into_iter().enumerate() {
            let start = defs.weapons.len();
            for (slot, record, reg) in [(0, "{}", (owner + 1) as u16), (1, cutter, 5u16)] {
                defs.weapons.push(WeaponDef {
                    owner, slot, class: None, base: None, geometry: None, muzzle: None, item: None,
                    record: bfe_content::json::parse(record).unwrap(), registry_id: Some(reg),
                });
            }
            defs.classes.push(ClassDef {
                name: defs.names.intern(name), side: defs.names.intern(side), base: None, record: Value::Null, body: None, clips: None,
                walker_clips: None, weapons: (start..defs.weapons.len()).collect(), award_weapons: vec![],
                drops: vec![], getup_time: 0., dive_time: 0., droideka_guns: vec![], registry_id: Some(registry_id),
            });
        }
        let mut arsenal = Arsenal::new(&defs, &mut ClientPrediction::default()).unwrap();
        // As a correction restores it: his own loadout, cutter firing
        // just before its next tick. Rows do not decay between frames.
        arsenal.rows = vec![arsenal.initial[2].clone(), arsenal.initial[3].clone()];
        arsenal.rows[1].firing = true;
        arsenal.rows[1].timer = 0.49;
        let facts = [(false, 0, 0.), (true, 1, 0.5), (false, 0, 0.), (true, 1, 0.5)];
        let mut history = History::default();
        let command = |held: u32| ClientCommand { held, ..Default::default() };
        history.push(&command(1u32 << ClientHeld::Secondary as u8), &ClientLook::default(), &ClientFlightCommand::default(), 1., 1., 1.);
        for frame in 0..30 {
            history.push(&command(1u32 << ClientHeld::Secondary as u8), &ClientLook::default(), &ClientFlightCommand::default(), 2. + frame as f64, 1., 2. + frame as f64);
            assert_eq!(
                restored_repair_in(&arsenal.rows, &facts, true, [history.firing(1.), history.secondary_held(1.)]),
                Some(3),
                "frame {frame}: his own class's entry, not the first sharer's"
            );
        }
        // Even at the ShotDelay boundary, then gone the frame he lets go.
        arsenal.rows[1].timer = 0.5;
        assert_eq!(restored_repair_in(&arsenal.rows, &facts, true, [history.firing(1.), history.secondary_held(1.)]), Some(3));
        history.push(&command(0), &ClientLook::default(), &ClientFlightCommand::default(), 99., 1., 99.);
        assert_eq!(restored_repair_in(&arsenal.rows, &facts, true, [history.firing(1.), history.secondary_held(1.)]), None);
    }

    #[test]
    fn recon_rounds_leave_shared_soldier_and_mounted_launches_alone() {
        use bfe_content::defs::{PropDef, WeaponDef};
        let mut defs = Defs::default();
        let gun = || bfe_content::json::parse(r#"{"ordnance":{"class":"bolt"}}"#).unwrap();
        let (rifle, turret, droid) = (gun(), gun(), gun());
        for weapon in [&rifle, &turret, &droid] {
            defs.registry.combat.push((String::new(), weapon.get("ordnance").unwrap().clone()));
        }
        defs.weapons.push(WeaponDef {
            owner: 0, slot: 0, class: None, base: None, geometry: None, muzzle: None, item: None,
            record: rifle.clone(), registry_id: Some(1),
        });
        let mut building = bfe_content::Object::new();
        building.set(std::rc::Rc::from("weapon"), turret.clone());
        defs.props.push(PropDef {
            index: 0, class: None, base: Some(defs.names.intern("armedbuilding")), model: None,
            record: Value::Object(std::rc::Rc::new(building)), bodies: None, weapon_id: None,
        });
        assert_eq!(recon_round(&defs, &rifle), None);
        assert_eq!(recon_round(&defs, &turret), None);
        assert_eq!(recon_round(&defs, &droid), Some(3), "same class, separate wire id");
    }

    #[test]
    fn mounted_weapon_defs_follow_the_arsenals_id_order() {
        use bfe_content::defs::{PropDef, SeatDef, VehicleClassDef};
        let mut defs = Defs::default();
        let record = |text: &str| bfe_content::json::parse(text).unwrap();
        let seat = |weapons: Vec<&str>| SeatDef {
            name: None,
            record: Value::Null,
            weapons: weapons.into_iter().map(record).collect(),
            weapon_ids: vec![],
        };
        // A vehicle the wire cannot name takes no ids; the next one's seats
        // and only its defined weapons follow, then the armed buildings.
        defs.vehicles.push(VehicleClassDef {
            name: defs.names.intern("unnamed"), base: None, model: None, record: Value::Null, template: None,
            seats: vec![seat(vec![r#"{"def":{"tag":"skipped"}}"#])], registry_id: None,
        });
        defs.vehicles.push(VehicleClassDef {
            name: defs.names.intern("tank"), base: None, model: None, record: Value::Null, template: None,
            seats: vec![
                seat(vec![r#"{"def":{"tag":"cannon"}}"#, "{}"]),
                seat(vec![r#"{"def":{"tag":"gunner"}}"#]),
            ],
            registry_id: Some(4),
        });
        defs.props.push(PropDef {
            index: 0, class: None, base: Some(defs.names.intern("armedbuilding")), model: None,
            record: record(r#"{"weapon":{"tag":"turret"}}"#), bodies: None, weapon_id: None,
        });
        defs.props.push(PropDef {
            index: 1, class: None, base: Some(defs.names.intern("building")), model: None,
            record: record(r#"{"weapon":{"tag":"not-a-turret"}}"#), bodies: None, weapon_id: None,
        });
        // An unarmed instance's explicit null is not a weapon definition.
        defs.props.push(PropDef {
            index: 2, class: None, base: Some(defs.names.intern("armedbuilding")), model: None,
            record: record(r#"{"weapon":null}"#), bodies: None, weapon_id: None,
        });
        let tags: Vec<_> = mounted_weapon_defs(&defs).iter().map(|def| def.get("tag").and_then(Value::as_str)).collect();
        assert_eq!(tags, [Some("cannon"), Some("gunner"), Some("turret")]);
        // The global and per-pilot owners must assign the same definition
        // ids. The turret indexes the live buildings, not the prop list.
        let mounted = Mounted::new(&defs, &mut ClientPrediction::default(), None, &[1, 0]).unwrap();
        let pilot = Mounted::new(&defs, &mut ClientPrediction::default(), Some(4), &[]).unwrap();
        assert_eq!(mounted.seats.len(), 3);
        assert_eq!(pilot.seats.len(), 2);
        for (i, seat) in mounted.seats.iter().enumerate() {
            assert_eq!(seat.definitions[0].def.0, (i + 1) as u32);
            if let Some(other) = pilot.seats.get(i) {
                assert_eq!(other.definitions[0].def, seat.definitions[0].def);
            }
        }
        assert_eq!(mounted.seats[2].class, 1);
    }

    #[test]
    fn arsenal_resolves_swapped_award_weapon_by_wire_id_and_restores_ordinary_weapon_on_end() {
        let class = ClassArsenal {
            slots: vec![(10, 0), (11, 1)],
            by_id: vec![(10, 0), (11, 1), (40, 2), (41, 3)],
        };
        assert_eq!(class.resolve(0, 10), Some(0));
        assert_eq!(class.resolve(0, 40), Some(2));
        assert_eq!(class.resolve(1, 41), Some(3));
        assert_eq!(class.resolve(0, 10), Some(0));
        assert_eq!(class.resolve(1, 0), Some(1));
    }
}
