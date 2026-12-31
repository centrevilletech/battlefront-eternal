//! The 2005 game's ground craft, in the record shape the hull pipeline reads.
//!
//! A 2005 battle's vehicle pack (hulls' classes, rigs, collision, pads) is made at load from the
//! mission's own data: the placed pads and the classes each team's side brings (the same rule the
//! 2004 import follows: a pad names one class per faction and role, and a team takes the class of
//! its faction and of its role, attacker or defender), the side's class records (their settings,
//! seats and weapons) and the map's vehicle pack (rig and collision). The record made is the one
//! the 2004 import writes, so the hulls, their seats, weapons, AI and publication run the one
//! pipeline for both games.

use crate::battle::{Battle, VehicleBufs};
use crate::collision::mask;
use crate::clips::{load_clips_by_crc, Clips};
use crate::odf::fnv;
use crate::value::{Object, Value};
use crate::vehicle_pack::{Swbf2VehicleClass, Swbf2VehicleModel, Swbf2VehiclePack, COLLISION_MASK_ORDNANCE};
use crate::zero_hash;
use std::collections::HashMap;
use std::rc::Rc;

/// What the mission's script said of its two teams: each one's faction name (`SetTeamName`).
#[derive(Clone, Debug, Default)]
pub struct TeamSetup {
    pub factions: [Option<String>; 2],
}

fn num(n: f64) -> Value {
    Value::Number(n)
}

fn text(s: &str) -> Value {
    Value::str(s)
}

fn arr(items: Vec<Value>) -> Value {
    Value::Array(Rc::new(items))
}

fn obj(entries: Vec<(&str, Value)>) -> Value {
    Value::Object(Rc::new(Object::from_written(entries.into_iter().map(|(k, v)| (Rc::from(k), v)).collect())))
}

fn numbers(values: impl IntoIterator<Item = f64>) -> Value {
    arr(values.into_iter().map(num).collect())
}

/// The faction prefix a pad's class keys use (`ClassRepATK`): a faction the pads do not name
/// takes the locals'.
fn prefix(faction: &str) -> &'static str {
    match faction.to_ascii_lowercase().as_str() {
        "all" | "alliance" => "All",
        "cis" => "CIS",
        "imp" | "empire" => "Imp",
        "rep" | "republic" => "Rep",
        _ => "Loc",
    }
}

/// A property by name, authored as the name or as its hash.
fn property<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let hashed = fnv(name);
    pairs
        .iter()
        .rev()
        .find(|(key, _)| key.eq_ignore_ascii_case(name) || key.eq_ignore_ascii_case(&hashed))
        .map(|(_, value)| value.as_str())
}

/// The class a pad brings for a team: the class of its faction and role.
pub fn pad_class(properties: &[(String, String)], faction: &str, attacking: bool) -> Option<String> {
    let key = format!("Class{}{}", prefix(faction), if attacking { "ATK" } else { "DEF" });
    property(properties, &key).filter(|class| !class.is_empty()).map(str::to_ascii_lowercase)
}

/// A space fighter's slot is its index in the expanded pad list. The registry,
/// the spawn screen and flight admission must skip the same non-flying pads
/// and count every slot on a pad that can produce several craft.
pub const MAX_SPACE_SPAWN_COUNT: u32 = 16;

/// The team a vehicle spawn serves, read in its properties' order as the
/// 2005 game reads them: `Team` sets it, and `ControlZone` sets it to the
/// team of the command post it names (one of the battle's posts in `world`);
/// a zone naming no post leaves it. Some maps' hangar spawns say team 0 and
/// get their team from their hangar's post alone.
pub fn pad_team(obj: &crate::map::PlacedObject, world: &Value) -> i32 {
    let posts = world.get("commandPosts").and_then(Value::as_array).unwrap_or(&[]);
    let mut team = obj.team;
    for (key, value) in &obj.properties {
        if key.eq_ignore_ascii_case("ControlZone") || key.eq_ignore_ascii_case("447c6db0") {
            let post = posts.iter().find(|p| p.get("name").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(value.trim())));
            if let Some(t) = post.and_then(|p| p.get("team")).and_then(Value::as_f64).filter(|t| t.is_finite()) {
                team = t as i32;
            }
        } else if key.eq_ignore_ascii_case("Team") || key.eq_ignore_ascii_case("a2fd7d0c") {
            if let Ok(t) = value.trim().parse::<i32>() {
                team = t;
            }
        }
    }
    team
}

/// Whether a pad's `SpawnCount` is zero: an add-on's way to leave the pad in place without a vehicle.
fn empty_pad(obj: &crate::map::PlacedObject) -> bool {
    property(&obj.properties, "SpawnCount").and_then(|s| s.trim().parse::<f64>().ok()) == Some(0.0)
}

/// Pick a loaded flyer for the pad owner, using the same team roles as
/// ground pads. Resolve each candidate before committing a fighter slot.
pub fn space_pad<T>(
    obj: &crate::map::PlacedObject,
    world: &Value,
    resolve: impl Fn(&str) -> Option<T>,
) -> Option<(T, u32, i32)> {
    if !obj.base.eq_ignore_ascii_case("vehiclespawn") || empty_pad(obj) { return None; }
    let team = pad_team(obj, world);
    let faction = |id: i32| {
        let key = id.to_string();
        world.get("vehicleFactions").and_then(|f| f.get(&key)).and_then(Value::as_str)
            .or_else(|| world.get("mission")?.get("teams")?.get(&key)?.get("name")?.as_str())
            .filter(|name| !name.is_empty())
    };
    let available = |key: &str| property(&obj.properties, key).map(str::trim).filter(|s| !s.is_empty()).and_then(&resolve);
    let for_team = |id| {
        let name = faction(id)?;
        [id == 1, id != 1].into_iter().find_map(|attacking| {
            let role = if attacking { "ATK" } else { "DEF" };
            available(&format!("Class{}{role}", prefix(name)))
        })
    };
    let class = for_team(team).or_else(|| available("ClassNeutral")).or_else(|| {
        // Unowned pads can still name a class for either active army.
        // Direct map probes may have no mission teams at all.
        // A stand-in roster infers the era but can have the teams reversed.
        let stand_in = world.get("vehicleFactions").is_none()
            && world.get("mission").and_then(|m| m.get("standIn")).is_some_and(Value::truthy);
        if faction(team).is_some() && !stand_in { return None; }
        if faction(1).is_some() || faction(2).is_some() {
            return for_team(1).or_else(|| for_team(2));
        }
        ["ClassRepATK", "ClassRepDEF", "ClassCISATK", "ClassCISDEF", "ClassAllATK",
            "ClassAllDEF", "ClassImpATK", "ClassImpDEF", "ClassLocATK", "ClassLocDEF"]
            .into_iter().find_map(available)
    })?;
    let count = property(&obj.properties, "SpawnCount")
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|n| (1.0..=f64::from(MAX_SPACE_SPAWN_COUNT)).contains(n))
        .map_or(1, |n| n as u32);
    Some((class, count, team))
}

/// One spawn identity per command flyer, including its replacement after
/// destruction. A space map can also have an independent ground fleet.
pub struct SpaceTransport<'a> {
    pub slot: usize,
    pub name: String,
    pub class: &'a str,
    pub unit: &'a Value,
}

pub fn space_transports(battle: &Battle) -> impl Iterator<Item = SpaceTransport<'_>> {
    let map = battle.swbf2.as_ref().map(|b| &b.map_admission).filter(|m| !m.has_terrain);
    map.into_iter().flat_map(|m| &m.placed).filter_map(|pad| {
        let (craft, count, _) = space_pad(pad, &battle.world, |wanted| {
            battle.sides.iter().filter_map(|s| s.units.as_object())
                .flat_map(|units| units.entries())
                .find(|(name, def)| name.eq_ignore_ascii_case(wanted)
                    && matches!(def.get("base").and_then(Value::as_str), Some("flyer" | "commandflyer")))
        })?;
        Some(std::iter::repeat_n(craft, count as usize))
    })
        .flatten().enumerate()
        .filter(|(_, (_, unit))| unit.get("base").and_then(Value::as_str) == Some("commandflyer"))
        .map(|(slot, (class, unit))| SpaceTransport { slot, name: format!("space-transport-{slot}"), class, unit })
}

/// The names the seat reader recognises, whether the file kept them as names or as hashes.
const KNOWN: &[&str] = &[
    "ControlSection", "WeaponSection", "WeaponName", "WeaponAmmo", "NextAimer", "NextBarrel", "AimerNodeName",
    "FirePointName", "FireNodeName", "AimerPitchLimits", "AimerYawLimits", "AimerYawRate", "AimerPitchRate",
    "HierarchyLevel", "FireOutsideLimits", "BarrelNodeName", "BarrelRecoil", "BarrelLength", "PitchLimits",
    "YawLimits", "EyePointOffset", "TrackCenter", "TrackOffset", "TiltValue", "FirstPersonFOV", "ThirdPersonFOV",
    "ForceMode", "AimTension", "MoveTension", "MoveTensionX", "MoveTensionY", "MoveTensionZ",
    "PitchTurnFactor", "YawTurnFactor", "TurretNodeName", "MountPos", "ChunkSection", "GeometryName", "AddSpringBody",
    "BodySpringLength", "BodyVelocitySpringFactor", "BodyVelocityDampFactor", "BodyOmegaXSpringFactor",
    "BodyOmegaXDampFactor", "BodyOmegaZSpringFactor", "BodyOmegaZDampFactor", "LegPairCount", "LegBoneLeft",
    "LegBoneRight", "LegBoneTopLeft", "LegBoneTopRight", "TerrainLeft", "TerrainRight", "FootBoneLeft",
    "FootBoneRight", "LegRayHitLength", "WalkerWidth", "WalkerOrientRoll", "ExplosionOffset",
    "DeathAnimationExplosion", "DeathAnimationExplosionTime", "FinalExplosionOffset", "FinalExplosion",
    "AnimationName", "AnimationSpeed",
];

/// The name a property key stands for: the file's own name, or the known name a hash is of.
fn resolve(key: &str) -> String {
    // The two hashes of the section marker whose name the files never spell.
    if key.eq_ignore_ascii_case("4cbe283c") || key.eq_ignore_ascii_case("1cd9f762") {
        return "ControlSection".into();
    }
    // The name of a walker's leg pair: the files spell it WalkerLegPair, or keep only its hash.
    if key.eq_ignore_ascii_case("2aea4add") || key.eq_ignore_ascii_case("WalkerLegPair") {
        return "LegPair".into();
    }
    // An aimer's fire point: some classes say FirePoint where the others say FirePointName.
    if key.eq_ignore_ascii_case("0df83e75") || key.eq_ignore_ascii_case("FirePoint") {
        return "FirePointName".into();
    }
    if key.len() == 8 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
        if let Some(name) = KNOWN.iter().find(|name| fnv(name).eq_ignore_ascii_case(key)) {
            return (*name).into();
        }
    }
    KNOWN.iter().find(|name| name.eq_ignore_ascii_case(key)).map_or_else(|| key.to_string(), |name| (*name).into())
}

const AIMER_KEYS: &[&str] =
    &["AimerPitchLimits", "AimerYawLimits", "AimerYawRate", "AimerPitchRate", "HierarchyLevel", "FireOutsideLimits"];
const BARREL_KEYS: &[&str] = &["BarrelNodeName", "BarrelRecoil", "BarrelLength"];

#[derive(Default)]
struct AimerRec {
    node: Option<String>,
    fire_point: Option<String>,
    keys: Vec<(String, String)>,
    barrels: Vec<Vec<(String, String)>>,
}

#[derive(Default)]
struct WeaponRec {
    aimers: Vec<AimerRec>,
    class: Option<String>,
    ammo: Option<f64>,
}

#[derive(Default)]
struct SeatRec {
    name: String,
    /// The seat's own vehicle position (`common.vehiclepositions.*`), as the seat names it at its start.
    position: Option<String>,
    settings: Object,
    weapons: Vec<WeaponRec>,
    aimers: Vec<AimerRec>,
}

enum Owner {
    Seat,
    Weapon(usize),
}

impl AimerRec {
    fn names_something(&self) -> bool {
        self.node.as_deref().is_some_and(|n| !n.is_empty())
            || self.barrels.iter().any(|b| {
                b.iter().any(|(k, v)| (k == "BarrelNodeName" || k == "FirePointName") && !v.is_empty())
            })
    }

    fn value(&self) -> Value {
        let mut entries: Vec<(Rc<str>, Value)> = Vec::new();
        if let Some(node) = &self.node {
            entries.push((Rc::from("node"), text(node)));
        }
        if let Some(point) = &self.fire_point {
            entries.push((Rc::from("FirePointName"), text(point)));
        }
        for (k, v) in &self.keys {
            entries.push((Rc::from(k.as_str()), text(v)));
        }
        if !self.barrels.is_empty() {
            let barrels = self
                .barrels
                .iter()
                .map(|b| Value::Object(Rc::new(Object::from_written(b.iter().map(|(k, v)| (Rc::from(k.as_str()), text(v))).collect()))))
                .collect();
            entries.push((Rc::from("barrels"), arr(barrels)));
        }
        Value::Object(Rc::new(Object::from_written(entries)))
    }
}

/// The aimer a key belongs to: the current one, else a new one on the current weapon (or on the seat
/// when no weapon has been named yet).
fn ensure_aimer(seat: &mut SeatRec, weapon: Option<usize>, aimer: &mut Option<(Owner, usize)>, barrel: &mut Option<usize>) {
    if aimer.is_some() {
        return;
    }
    *barrel = None;
    *aimer = Some(match weapon {
        Some(w) => {
            seat.weapons[w].aimers.push(AimerRec::default());
            (Owner::Weapon(w), seat.weapons[w].aimers.len() - 1)
        }
        None => {
            seat.aimers.push(AimerRec::default());
            (Owner::Seat, seat.aimers.len() - 1)
        }
    });
}

fn aimer_mut<'a>(seat: &'a mut SeatRec, owner: &Owner, index: usize) -> &'a mut AimerRec {
    match owner {
        Owner::Seat => &mut seat.aimers[index],
        Owner::Weapon(w) => &mut seat.weapons[*w].aimers[index],
    }
}

fn leading_number(value: &str) -> Option<f64> {
    let trimmed = value.trim_start();
    let end = trimmed
        .char_indices()
        .take_while(|(_, c)| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    (1..=end).rev().find_map(|n| trimmed.get(..n).and_then(|s| s.parse::<f64>().ok())).filter(|n| n.is_finite())
}

/// The seats of a class from its ordered properties: each control section's settings, its weapon
/// slots with their aimers and barrels.
fn seats(properties: &[(String, String)]) -> Vec<SeatRec> {
    let mut seats: Vec<SeatRec> = Vec::new();
    let mut weapon: Option<usize> = None;
    let mut aimer: Option<(Owner, usize)> = None;
    let mut barrel: Option<usize> = None;
    let mut hull_section = true;
    for (raw_key, value) in properties {
        let key = resolve(raw_key);
        if key.eq_ignore_ascii_case("ChunkSection") {
            break;
        }
        if key == "ControlSection" {
            hull_section = value.eq_ignore_ascii_case("BODY");
        }
        // VehiclePosition divides riders, while the enclosing control section
        // still owns the hull health until a new section starts.
        if hull_section && key.eq_ignore_ascii_case("MaxHealth") {
            if let Some(body) = seats.first_mut() {
                body.settings.set(Rc::from("MaxHealth"), text(value));
            }
        }
        let walker_section = key.eq_ignore_ascii_case("WalkerSection");
        if (key == "ControlSection" || walker_section)
            && value.eq_ignore_ascii_case("BODY")
            && seats.last().is_some_and(|s| s.name.eq_ignore_ascii_case("BODY"))
        {
            continue;
        }
        // A class with no control sections keeps each seat under a vehicle position of its own (the pilot's,
        // then the gunner's, then the rear rider's): a position of another role than the seat's, after the seat's
        // first weapon, begins the next seat.
        // A position spelled `common.vehicleposition.*` belongs to a weapon, not to a seat.
        let seat_position = (key == "VehiclePosition" && value.starts_with("common.vehiclepositions.")).then_some(value);
        // A seat that holds no weapon yet takes the position as its own (a one-rider walker names a pilot and then
        // a gunner for the one rider).
        let new_position = seat_position.is_some_and(|p| {
            seats.last().is_some_and(|s| !s.weapons.is_empty() && s.position.as_deref().is_some_and(|held| held != p))
        });
        if key == "ControlSection" || walker_section || seats.is_empty() || new_position {
            let name = if key == "ControlSection" || walker_section {
                value.clone()
            } else if new_position {
                format!("SEAT{}", seats.len() + 1)
            } else {
                "BODY".to_string()
            };
            seats.push(SeatRec { name, ..Default::default() });
            weapon = None;
            aimer = None;
            barrel = None;
        }
        if let (Some(position), Some(seat)) = (seat_position, seats.last_mut()) {
            seat.position.get_or_insert_with(|| position.clone());
        }
        let seat = seats.last_mut().expect("a seat was pushed");
        match key.as_str() {
            "WeaponSection" => {
                // The section's number is the weapon's place in the seat, from 1: a class may name its first
                // weapon and only then open WeaponSection 1 to give that weapon its aimers.
                let place = leading_number(value).filter(|n| (1.0..=MAX_WEAPON_SECTION).contains(n) && n.fract() == 0.0);
                let at = match place {
                    Some(n) => {
                        let at = n as usize - 1;
                        while seat.weapons.len() <= at {
                            seat.weapons.push(WeaponRec::default());
                        }
                        at
                    }
                    None => {
                        seat.weapons.push(WeaponRec::default());
                        seat.weapons.len() - 1
                    }
                };
                weapon = Some(at);
                aimer = None;
                barrel = None;
            }
            "WeaponName" => {
                let at = *weapon.get_or_insert_with(|| {
                    seat.weapons.push(WeaponRec::default());
                    seat.weapons.len() - 1
                });
                seat.weapons[at].class = Some(value.clone());
            }
            "WeaponAmmo" if weapon.is_some() => {
                seat.weapons[weapon.expect("checked")].ammo = leading_number(value).or(Some(0.0));
            }
            "NextAimer" => {
                aimer = None;
                barrel = None;
            }
            "NextBarrel" => barrel = None,
            "AimerNodeName" | "FirePointName" | "FireNodeName" => {
                ensure_aimer(seat, weapon, &mut aimer, &mut barrel);
                let (owner, index) = aimer.as_ref().expect("ensured");
                let record = aimer_mut(seat, owner, *index);
                if key == "AimerNodeName" {
                    record.node = Some(value.clone());
                } else if let Some(at) = barrel {
                    set_pair(&mut record.barrels[at], "FirePointName", value);
                } else {
                    record.fire_point = Some(value.clone());
                }
            }
            k if AIMER_KEYS.contains(&k) || BARREL_KEYS.contains(&k) => {
                ensure_aimer(seat, weapon, &mut aimer, &mut barrel);
                let (owner, index) = aimer.as_ref().expect("ensured");
                let record = aimer_mut(seat, owner, *index);
                if BARREL_KEYS.contains(&k) {
                    if barrel.is_none() {
                        record.barrels.push(Vec::new());
                        barrel = Some(record.barrels.len() - 1);
                    }
                    set_pair(&mut record.barrels[barrel.expect("set above")], k, value);
                } else {
                    set_pair(&mut record.keys, k, value);
                }
            }
            k => {
                // The hull pipeline reads whether a rider can be shot by the key's hash; the 2005 class files
                // spell it out.
                if k.eq_ignore_ascii_case("IsPilotExposed") {
                    seat.settings.set(Rc::from(PILOT_EXPOSED), text(value));
                }
                seat.settings.set(Rc::from(k), text(value));
            }
        }
    }
    for seat in &mut seats {
        for aimer in seat.aimers.iter_mut().chain(seat.weapons.iter_mut().flat_map(|w| w.aimers.iter_mut())) {
            aimer.own_unnamed_barrels();
        }
        for weapon in &mut seat.weapons {
            gather_fire_points(&mut weapon.aimers);
        }
    }
    // A record that names no aimer node and no barrel aims nothing: its limits are the seat's.
    for seat in &mut seats {
        let mut stray: Vec<(String, String)> = Vec::new();
        let mut keep = |aimers: &mut Vec<AimerRec>| {
            let mut kept = Vec::new();
            for aimer in aimers.drain(..) {
                if aimer.names_something() {
                    kept.push(aimer);
                } else {
                    stray.extend(aimer.fire_point.map(|point| ("FirePointName".to_string(), point)));
                    stray.extend(aimer.keys);
                }
            }
            *aimers = kept;
        };
        keep(&mut seat.aimers);
        for weapon in &mut seat.weapons {
            keep(&mut weapon.aimers);
        }
        for (k, v) in stray {
            if !seat.settings.has(&k) {
                seat.settings.set(Rc::from(k.as_str()), text(&v));
            }
        }
    }
    seats
}

/// The most weapons a seat's sections number.
const MAX_WEAPON_SECTION: f64 = 8.0;

/// The hash of IsPilotExposed, the key the hull pipeline's rider reads.
const PILOT_EXPOSED: &str = "2b60e217";

impl AimerRec {
    /// A barrel record that names neither a barrel node nor a fire point (only its recoil or length) is
    /// the aimer's own barrel: it fires from the aimer's fire point, else from the aimer's node, and kicks
    /// only by the recoil the class gives. Without an aimer node it is nothing.
    fn own_unnamed_barrels(&mut self) {
        let named = |b: &Vec<(String, String)>| b.iter().any(|(k, v)| (k == "BarrelNodeName" || k == "FirePointName") && !v.is_empty());
        let mut owned = false;
        let node = self.node.clone().filter(|n| !n.is_empty());
        let fire_point = self.fire_point.clone();
        self.barrels.retain_mut(|barrel| {
            if named(barrel) {
                return true;
            }
            let Some(node) = node.as_deref().filter(|_| !owned) else { return false };
            owned = true;
            set_pair(barrel, "BarrelNodeName", node);
            if let Some(point) = fire_point.as_deref() {
                set_pair(barrel, "FirePointName", point);
            }
            if !barrel.iter().any(|(k, _)| k == "BarrelRecoil") {
                set_pair(barrel, "BarrelRecoil", "0");
            }
            true
        });
    }
}

/// An aimer record that names only a fire point, after an aimer that turns a node, is another muzzle of
/// that aimer (a launcher's tubes): each becomes one of its barrels, after the aimer's own muzzle.
fn gather_fire_points(aimers: &mut Vec<AimerRec>) {
    let mut out: Vec<AimerRec> = Vec::with_capacity(aimers.len());
    for aimer in aimers.drain(..) {
        let only_point = aimer.node.is_none() && aimer.barrels.is_empty();
        if let (true, Some(point), Some(last)) = (only_point, aimer.fire_point.as_deref(), out.last_mut().filter(|l| l.node.is_some())) {
            if last.barrels.is_empty() {
                let first = match last.fire_point.as_deref() {
                    Some(own) => vec![("FirePointName".to_string(), own.to_string())],
                    None => vec![
                        ("BarrelNodeName".to_string(), last.node.clone().unwrap_or_default()),
                        ("BarrelRecoil".to_string(), "0".to_string()),
                    ],
                };
                last.barrels.push(first);
            }
            last.barrels.push(vec![("FirePointName".to_string(), point.to_string())]);
            continue;
        }
        out.push(aimer);
    }
    *aimers = out;
}

fn set_pair(list: &mut Vec<(String, String)>, key: &str, value: &str) {
    match list.iter_mut().find(|(k, _)| k == key) {
        Some(slot) => slot.1 = value.to_string(),
        None => list.push((key.to_string(), value.to_string())),
    }
}

/// A barrel a placed gun's class kicks back as it fires.
#[derive(Clone, Debug, PartialEq)]
pub struct KickingBarrel {
    pub node: String,
    /// The fire point its rounds leave from, where the class ties one to it.
    pub fire_point: Option<String>,
    /// `BarrelRecoil` in metres, else a quarter of the barrel's `BarrelLength`.
    pub recoil: f64,
}

/// The barrels a class both names and gives a `BarrelRecoil` or a `BarrelLength` under its weapon
/// `weapon`, in order. A length alone kicks a quarter of itself; a stated recoil, 0 too, stands. As
/// for the hulls, a recoil without a barrel of its own (our record then names the aimer's node) kicks
/// nothing, and neither does an aimer that only carries others. An aimer the class puts under no named
/// weapon is `weapon`'s only when the class names no other.
pub fn kicking_barrels(properties: &[(String, String)], weapon: &str) -> Vec<KickingBarrel> {
    placed_barrels(properties, weapon).kicks
}

/// A fixed weapon's independent recoil settings and barrel lengths.
/// A barrel with no recoil may still have a length.
#[derive(Default)]
pub struct PlacedBarrels {
    pub kicks: Vec<KickingBarrel>,
    /// Every barrel in firing order with its `BarrelLength`, 0 where it gives none.
    pub lengths: Vec<(String, f64)>,
}

pub fn placed_barrels(properties: &[(String, String)], weapon: &str) -> PlacedBarrels {
    let value = |barrel: &[(String, String)], key: &str| -> Option<String> {
        barrel
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let seats = seats(properties);
    let wanted = |class: &str| class.trim().eq_ignore_ascii_case(weapon.trim());
    let only = seats
        .iter()
        .flat_map(|s| &s.weapons)
        .filter_map(|w| w.class.as_deref())
        .all(wanted);
    let mut out = PlacedBarrels::default();
    for seat in &seats {
        let unnamed = seat.aimers.iter().filter(|_| only);
        let weapons = seat
            .weapons
            .iter()
            .filter(|w| w.class.as_deref().map_or(only, wanted));
        for aimer in unnamed.chain(weapons.flat_map(|w| &w.aimers)) {
            if value(&aimer.keys, "HierarchyLevel")
                .and_then(|v| leading_number(&v))
                .is_some_and(|n| n != 0.0)
            {
                continue;
            }
            for barrel in &aimer.barrels {
                let Some(node) = value(barrel, "BarrelNodeName") else {
                    continue;
                };
                let length = value(barrel, "BarrelLength").and_then(|v| leading_number(&v)).unwrap_or(0.);
                out.lengths.push((node.clone(), length));
                if aimer
                    .node
                    .as_deref()
                    .is_some_and(|a| a.trim().eq_ignore_ascii_case(&node))
                {
                    continue;
                }
                let recoil = value(barrel, "BarrelRecoil").and_then(|v| leading_number(&v)).unwrap_or(length * 0.25);
                if recoil == 0.0 {
                    continue;
                }
                // A fire point named before the aimer's only barrel is that barrel's.
                let shared = aimer
                    .fire_point
                    .as_ref()
                    .filter(|_| aimer.barrels.len() == 1);
                let fire_point = value(barrel, "FirePointName").or_else(|| shared.cloned());
                out.kicks.push(KickingBarrel {
                    node,
                    fire_point,
                    recoil,
                });
            }
        }
    }
    out
}

/// A hover's springs: each `AddSpringBody x y z r` is a sphere in the hull's frame pressed in at most
/// its travel (half its radius unless set), with six factors on its lift, the lift's damping, its pitch,
/// the pitch's damping, its roll and the roll's damping. The pitch factor is -1 in front (z over 0.1),
/// 1 behind (under -0.1), else 0; the roll factor 1 on the +x side, -1 on the other, else 0; the rest 1.
/// The body keys that follow change the spring added last. Six at most.
fn springs(properties: &[(String, String)]) -> Vec<Value> {
    const FACTORS: [&str; 6] = [
        "BodyVelocitySpringFactor", "BodyVelocityDampFactor", "BodyOmegaXSpringFactor", "BodyOmegaXDampFactor",
        "BodyOmegaZSpringFactor", "BodyOmegaZDampFactor",
    ];
    struct Spring {
        at: [f64; 3],
        radius: f64,
        length: f64,
        factors: [f64; 6],
    }
    let mut out: Vec<Spring> = Vec::new();
    let mut travel = 0.5;
    for (raw_key, value) in properties {
        let key = resolve(raw_key);
        if key == "GeometryName" {
            travel = 0.5;
        } else if raw_key.eq_ignore_ascii_case("77d6d149") {
            travel = leading_number(value).unwrap_or(travel);
        } else if key == "AddSpringBody" {
            let parts: Vec<f64> = value.split_whitespace().filter_map(|p| p.parse::<f64>().ok()).collect();
            if parts.len() < 4 || out.len() >= 6 {
                continue;
            }
            let (x, y, z, r) = (parts[0], parts[1], parts[2], parts[3]);
            let pitch = if z > 0.1 { -1.0 } else if z < -0.1 { 1.0 } else { 0.0 };
            let roll = if x > 0.1 { 1.0 } else if x < -0.1 { -1.0 } else { 0.0 };
            out.push(Spring { at: [x, y, z], radius: r, length: travel * r, factors: [1.0, 1.0, pitch, 1.0, roll, 1.0] });
        } else if key == "BodySpringLength" {
            if let Some(last) = out.last_mut() {
                last.length = leading_number(value).unwrap_or(last.length);
            }
        } else if let Some(i) = FACTORS.iter().position(|name| *name == key) {
            if let Some(last) = out.last_mut() {
                last.factors[i] = leading_number(value).unwrap_or(last.factors[i]);
            }
        }
    }
    out.into_iter()
        .map(|s| {
            obj(vec![
                ("at", numbers(s.at)),
                ("radius", num(s.radius)),
                ("length", num(s.length)),
                ("factors", numbers(s.factors)),
            ])
        })
        .collect()
}

fn pairs_of(unit: &Value) -> Vec<(String, String)> {
    crate::map::read_property_pairs(unit.get("properties"))
}

/// The unit's weapon record of a class, as the side's loader made it.
fn weapon_record<'a>(unit: &'a Value, class: &str) -> Option<&'a Value> {
    unit.get("weapons")?.as_array()?.iter().find(|w| {
        ["class", "weapon"].iter().any(|key| w.get(key).and_then(Value::as_str).is_some_and(|c| c.eq_ignore_ascii_case(class)))
    })
}

fn seat_value(seat: &SeatRec, unit: &Value) -> Value {
    let mut weapons = Vec::new();
    for w in &seat.weapons {
        let Some(class) = w.class.as_deref() else { continue };
        let Some(record) = weapon_record(unit, class) else { continue };
        let mut def = record.as_object().cloned().unwrap_or_default();
        def.set(Rc::from("ammo"), num(w.ammo.unwrap_or(0.0)));
        // Prepared 2005 unit records number channels across the whole vehicle rather than per seat,
        // leaving gunner seats with channel 2 (which wire encoding drops) or channel 1 on a primary gun.
        def.set(Rc::from("channel"), num(weapons.len().min(1) as f64));
        let aimers = if w.aimers.is_empty() { &seat.aimers } else { &w.aimers };
        weapons.push(obj(vec![
            ("aimers", arr(aimers.iter().map(AimerRec::value).collect())),
            ("class", text(class)),
            ("ammo", num(w.ammo.unwrap_or(0.0))),
            ("def", Value::Object(Rc::new(def))),
        ]));
    }
    let mut entries = vec![
        ("name", text(&seat.name)),
        ("settings", Value::Object(Rc::new(seat.settings.clone()))),
        ("weapons", arr(weapons)),
    ];
    // The seat's own place (`common.vehiclepositions.pilot`, `.gunner`, `.rear`): the one a seat's HUD and seat list are
    // named for. `settings.VehiclePosition` holds the earliest position of any kind the seat names, which a weapon's
    // singular `common.vehicleposition.*` could precede.
    if let Some(position) = &seat.position {
        entries.push(("position", text(position)));
    }
    if !seat.aimers.is_empty() {
        entries.push(("aimers", arr(seat.aimers.iter().map(AimerRec::value).collect())));
    }
    obj(entries)
}

/// The clips a walker's bank holds for the walker class.
const WALKER_ACTIONS: [&str; 12] = [
    "idle", "death01", "idle_to_leftfoot", "idle_to_rightfoot", "leftfoot_to_idle", "rightfoot_to_idle",
    "leftfoot_up", "rightfoot_up", "turnl", "turnr", "walk_leftfoot_rightfoot", "walk_rightfoot_leftfoot",
];

/// A side's animation bank: its description and floats.
struct Bank {
    meta: Value,
    floats: Rc<[f32]>,
}

fn to_four_places(v: f64) -> f64 {
    (v * 1e4).round() / 1e4 + 0.0
}

fn numbers_of(value: &str) -> Option<Vec<f64>> {
    value.split_whitespace().map(|p| p.parse::<f64>().ok().filter(|n| n.is_finite())).collect()
}

/// Where a walker's foot primitive meets the ground, in the supplied frame: the primitive's centre less its up
/// axis times half the height it reports (a sphere's diameter, a cylinder's or box's second size).
fn foot_bottom(kind: u8, size: [f64; 3], matrix: &[f64; 16]) -> [f64; 3] {
    let height = match kind {
        0 | 1 | 3 => 2.0 * size[0],
        2 | 4 => size[1],
        _ => 0.0,
    };
    [0, 1, 2].map(|i| to_four_places(matrix[12 + i] - matrix[4 + i] * height / 2.0))
}

/// FootstepSound0..5 follow TerrainCollision order, which can differ from both
/// the model's primitive order and the leg pairs used for ground following.
fn walker_footfalls(properties: &[(String, String)], model: &Swbf2VehicleModel) -> Option<Value> {
    use crate::three::Matrix4;

    let terrain = fnv("TerrainCollision");
    let mut feet = Vec::new();
    for (_, name) in properties.iter()
        .take_while(|(key, _)| resolve(key) != "ChunkSection")
        .filter(|(key, _)| key.eq_ignore_ascii_case("TerrainCollision") || key.eq_ignore_ascii_case(&terrain))
    {
        // Only bind a direct sequence of sound slots. Some walkers include
        // a body collider here or skip slots for a missing middle leg pair.
        if feet.len() == 6 || property(properties, &format!("FootstepSound{}", feet.len())).is_none() {
            return None;
        }
        // Require a complete binding so a missing primitive cannot shift
        // later sounds onto the wrong feet. The pose supplies the joint's
        // world matrix, so undo the pack's bind transform exactly once.
        let shape = model.primitives.iter().find(|p| p.name.eq_ignore_ascii_case(name))?;
        let bone = model.skeleton.get(shape.joint?)?;
        let inverse = Matrix4::from_array(&bone.matrix).inverted();
        let local = Matrix4::multiply_matrices(&inverse, &Matrix4::from_array(&shape.matrix));
        let bottom = foot_bottom(shape.kind, shape.size, &local.elements);
        let (_, turn, _) = local.decompose();
        let turn = [turn.x, turn.y, turn.z, turn.w];
        if !bottom.iter().chain(&turn).all(|v| v.is_finite()) {
            return None;
        }
        feet.push(obj(vec![
            ("bone", text(&bone.name)),
            ("bottom", numbers(bottom)),
            ("turn", numbers(turn)),
        ]));
    }
    if feet.is_empty() {
        return None;
    }
    // The class can set the detector and lift height after its chunk sections.
    let mut stomp = Vec::new();
    for (key, field) in [("StompDetectionType", "detection"), ("StompThreshold", "threshold"), ("HydraulicSoundHeight", "hydraulic")] {
        if let Some(value) = property(properties, key).and_then(leading_number) {
            stomp.push((field, num(value)));
        }
    }
    if let Some(effect) = property(properties, "StompEffect") {
        stomp.push(("effect", text(effect)));
    }
    Some(obj(vec![("feet", arr(feet)), ("stomp", obj(stomp))]))
}

/// A walker's leg pairs as the class keeps them: each pair's left and right foot primitive, leg and foot
/// bones and where the foot's bottom sits in the hull's frame. None for a walker without leg pairs or whose
/// feet the model lacks.
fn leg_pairs(properties: &[(String, String)], model: &Swbf2VehicleModel) -> Option<Value> {
    struct Side {
        prim: String,
        leg: String,
        foot: String,
    }
    struct Pair {
        name: String,
        left: Side,
        right: Side,
    }
    let blank = || Side { prim: String::new(), leg: String::new(), foot: String::new() };
    let (mut ray, mut width, mut orient) = (2.5, 1.0, false);
    let mut pairs: Vec<Pair> = Vec::new();
    for (raw_key, value) in properties {
        let key = resolve(raw_key);
        if key.eq_ignore_ascii_case("ChunkSection") {
            break;
        }
        let lower = value.to_ascii_lowercase();
        match key.as_str() {
            "LegPair" => pairs.push(Pair { name: value.clone(), left: blank(), right: blank() }),
            "TerrainLeft" | "TerrainRight" | "LegBoneLeft" | "LegBoneRight" | "FootBoneLeft" | "FootBoneRight" => {
                let Some(pair) = pairs.last_mut() else { continue };
                let side = if key.ends_with("Left") { &mut pair.left } else { &mut pair.right };
                if key.starts_with("Terrain") {
                    side.prim = lower;
                } else if key.starts_with("LegBone") {
                    side.leg = lower;
                } else {
                    side.foot = lower;
                }
            }
            "LegRayHitLength" => ray = leading_number(value).unwrap_or(2.5),
            "WalkerWidth" => width = leading_number(value).unwrap_or(1.0),
            "WalkerOrientRoll" => orient = leading_number(value).unwrap_or(0.0) != 0.0,
            _ => {}
        }
    }
    if pairs.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for pair in &pairs {
        let mut sides = Vec::new();
        for side in [&pair.left, &pair.right] {
            let shape = model.primitives.iter().find(|p| p.name.eq_ignore_ascii_case(&side.prim))?;
            let at = foot_bottom(shape.kind, shape.size, &shape.matrix);
            sides.push(obj(vec![
                ("prim", text(&side.prim)),
                ("leg", text(&side.leg)),
                ("foot", text(&side.foot)),
                ("at", numbers(at)),
            ]));
        }
        let right = sides.pop()?;
        let left = sides.pop()?;
        out.push(obj(vec![("name", text(&pair.name)), ("left", left), ("right", right)]));
    }
    Some(obj(vec![("rayLength", num(ray)), ("width", num(width)), ("orientRoll", Value::Bool(orient)), ("pairs", arr(out)), ("swbf2", Value::Bool(true))]))
}

/// What a walker's blast and dying read: where the blast goes off, the effects played while its death clip runs,
/// their interval, where the final blast goes off, and how long the dying lasts (None without a death clip).
fn walker_fx(properties: &[(String, String)], clips: Option<&Clips>, animation_speed: f64, model: &Swbf2VehicleModel) -> Value {
    let mut entries: Vec<(&str, Value)> = Vec::new();
    if let Some(legs) = leg_pairs(properties, model) {
        entries.push(("legs", legs));
    }
    let (mut effects, mut interval, mut final_offset) = (Vec::new(), 0.4, [0.0; 3]);
    let mut blast_offset = None;
    for (raw_key, value) in properties {
        match resolve(raw_key).as_str() {
            "ChunkSection" => break,
            "ExplosionOffset" => blast_offset = numbers_of(value).filter(|n| n.len() >= 3).map(|n| [n[0], n[1], n[2]]).or(blast_offset),
            "DeathAnimationExplosion" if effects.len() < 4 => effects.push(text(value)),
            "DeathAnimationExplosionTime" => interval = leading_number(value).unwrap_or(0.4),
            "FinalExplosionOffset" => {
                if let Some(n) = numbers_of(value).filter(|n| n.len() >= 3) {
                    final_offset = [n[0], n[1], n[2]];
                }
            }
            _ => {}
        }
    }
    if let Some(offset) = blast_offset {
        entries.push(("explosionOffset", numbers(offset)));
    }
    let death = clips.and_then(|c| c.get("death01")).filter(|c| c.frames_f64() > 0.0);
    if let Some(death) = death {
        let speed = if animation_speed == 0.0 { 1.0 } else { animation_speed };
        entries.push(("dying", obj(vec![
            ("effects", arr(effects)),
            ("interval", num(interval)),
            ("finalOffset", numbers(final_offset)),
            ("span", num(to_four_places(death.frames_f64() / death.fps / speed))),
        ])));
    }
    obj(entries)
}

/// The nodes a walker's guns turn and slide (each section's TurretNodeName, AimerNodeName and
/// BarrelNodeName), lower-cased: its chunks' keys are not its own.
fn aimed_nodes(properties: &[(String, String)]) -> Vec<String> {
    properties
        .iter()
        .map(|(k, v)| (resolve(k), v))
        .take_while(|(k, _)| !k.eq_ignore_ascii_case("ChunkSection"))
        .filter(|(k, v)| matches!(k.as_str(), "TurretNodeName" | "AimerNodeName" | "BarrelNodeName") && !v.trim().is_empty())
        .map(|(_, v)| v.trim().to_ascii_lowercase())
        .collect()
}

/// The bank's clips of a walker or a flyer (`actions`) bound to its rig, written as the hull pipeline's animation record
/// (each clip's floats appended to `floats`). The clips leave out the nodes the guns turn and slide
/// (`aimed`): those start from the model's own rest pose, and only the aim and the recoil move them,
/// as the 2005 game draws them. A walker's clips do not always fit its model there: the AT-TE's
/// keep its main cannon's barrel node metres from the turret it sits on, and the AT-AT's key its
/// head and chin guns half a turn round.
fn hull_animation(actions: &[&str], bank_name: &str, bank: &Bank, bones: &[String], aimed: &[String], floats: &mut Vec<f32>) -> Option<(Clips, Value)> {
    let names: HashMap<String, Vec<String>> =
        actions.iter().map(|name| (zero_hash::crc_hex(name), vec![(*name).to_string()])).collect();
    let (mut clips, stats) = load_clips_by_crc(&bank.meta, &bank.floats, &[bank_name.to_string()], bones, &names).ok()?;
    if stats.banks.is_empty() {
        return None;
    }
    for track in clips.list.iter_mut().flat_map(|clip| clip.tracks.iter_mut()) {
        if *track >= 0.0 && bones.get(*track as usize).is_some_and(|bone| aimed.contains(bone)) {
            *track = -1.0;
        }
    }
    let mut written: Vec<(Rc<str>, Value)> = Vec::new();
    let mut fps = 30.0;
    for clip in clips.list.iter().filter(|c| actions.contains(&c.name.as_str())) {
        fps = clip.fps;
        let offset = floats.len();
        floats.extend_from_slice(clip.data());
        written.push((Rc::from(clip.name.as_str()), obj(vec![
            ("frames", clip.frames.clone()),
            ("flags", num(if clip.root_motion { 1.0 } else { 0.0 })),
            ("tracks", numbers(clip.tracks.iter().copied())),
            ("offset", num(offset as f64)),
            ("travel", numbers([clip.stride, 0.0, 0.0])),
        ])));
    }
    if written.is_empty() {
        return None;
    }
    let meta = obj(vec![("fps", num(fps)), ("clips", Value::Object(Rc::new(Object::from_written(written))))]);
    Some((clips, meta))
}

/// A 2005 ground hull's boost as the hover and walker class readers keep it: the speed it boosts to, a hover's
/// acceleration while boosting, and its energy: the bar (EnergyBar, 100 when unset), the balance at which a spent
/// bar lets it boost again (EnergyMinSprint, 20 when unset, never above the bar), what boosting spends a second
/// (EnergyBoostDrain) and what the bar refills a second otherwise (EnergyAutoRestore). None for a class that cannot
/// boost: a hover whose BoostSpeed is not above 0, a walker whose BoostSpeed is not above its MaxSpeed.
fn boost_record(base: &str, pairs: &[(String, String)]) -> Option<Value> {
    let end = pairs.iter().position(|(k, _)| resolve(k).eq_ignore_ascii_case("ChunkSection")).unwrap_or(pairs.len());
    let pairs = &pairs[..end];
    let number = |name: &str, fallback: f64| property(pairs, name).and_then(leading_number).unwrap_or(fallback);
    let speed = number("BoostSpeed", 0.0);
    let walking = matches!(base, "walker" | "commandwalker");
    if !(speed > if walking { number("MaxSpeed", 0.0) } else { 0.0 }) {
        return None;
    }
    // The energy reader takes its keys in order: EnergyBar sets the bar (a negative one is 0) and lowers a threshold
    // above it; EnergyMinSprint or EnergyOverheat sets the threshold (a negative one is 0) and raises a bar below it.
    let (mut bar, mut threshold) = (100.0_f64, 20.0_f64);
    for (key, value) in pairs {
        let Some(v) = leading_number(value) else { continue };
        if key.eq_ignore_ascii_case("EnergyBar") || key.eq_ignore_ascii_case(&fnv("EnergyBar")) {
            if v < 0.0 {
                bar = 0.0;
            } else {
                bar = v;
                threshold = threshold.min(v);
            }
        } else if ["EnergyMinSprint", "EnergyOverheat"].iter().any(|k| key.eq_ignore_ascii_case(k) || key.eq_ignore_ascii_case(&fnv(k))) {
            if v < 0.0 {
                threshold = 0.0;
            } else {
                threshold = v;
                bar = bar.max(v);
            }
        }
    }
    let mut entries = vec![
        ("speed", num(speed)),
        ("bar", num(bar)),
        ("threshold", num(threshold)),
        ("drain", num(number("EnergyBoostDrain", 0.0))),
        ("restore", num(number("EnergyAutoRestore", 0.0))),
    ];
    if !walking {
        entries.push(("acceleration", num(number("BoostAcceleration", 0.0))));
    }
    Some(obj(entries))
}

/// A 2005 walker's own pace: it walks at its class's MaxSpeed (the 2005 walker plays its walk clip faster or
/// slower to keep up, rather than taking the clip's pace) and steps sideways at its MaxStrafeSpeed, 0 when the class
/// gives none.
fn walk_record(pairs: &[(String, String)]) -> Value {
    let end = pairs.iter().position(|(k, _)| resolve(k).eq_ignore_ascii_case("ChunkSection")).unwrap_or(pairs.len());
    let number = |name: &str| property(&pairs[..end], name).and_then(leading_number);
    let mut entries = vec![("strafe", num(number("MaxStrafeSpeed").unwrap_or(0.0).max(0.0)))];
    if let Some(speed) = number("MaxSpeed") {
        entries.push(("speed", num(speed)));
    }
    // How fast the walker turns (radians a second): standing, pushed by its stick, boosting; the class reader's
    // defaults where a class names none.
    let turn = [("StoppedTurnSpeed", 0.1), ("ForwardTurnSpeed", 0.1), ("BoostTurnSpeed", 0.01)];
    entries.push(("turn", arr(turn.iter().map(|(key, default)| num(number(key).unwrap_or(*default))).collect())));
    obj(entries)
}

/// A 2005 command walker's post is defined on its chassis. Keep every
/// SpawnPointLocation in order before the seat settings collapse repeated
/// keys. Coordinates are hull-local and the optional facing is in degrees.
fn command_walker_post(pairs: &[(String, String)]) -> Option<Value> {
    let end = pairs.iter().position(|(key, value)| {
        let key = resolve(key);
        key == "ChunkSection" || key.eq_ignore_ascii_case("TurretSection")
            || ((key == "ControlSection" || key.eq_ignore_ascii_case("WalkerSection")) && !value.eq_ignore_ascii_case("BODY"))
    }).unwrap_or(pairs.len());
    let body = &pairs[..end];
    let count = property(body, "SpawnPointCount")?.trim().parse::<u32>().ok()?;
    let hash = fnv("SpawnPointLocation");
    let points: Vec<_> = body.iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("SpawnPointLocation") || k.eq_ignore_ascii_case(&hash))
        .take(count as usize)
        .filter_map(|(_, value)| {
            let point = numbers_of(value)?;
            match *point.as_slice() {
                [x, y, z] => Some(numbers([x, y, z, 0.])),
                [x, y, z, yaw] => Some(numbers([x, y, z, yaw])),
                _ => None,
            }
        }).collect();
    if points.is_empty() { return None; }
    let mut record = vec![("spawnPoints", arr(points))];
    let bleed = crate::odf::parse_int10(property(body, "ValueBleed").map(text).as_ref());
    if bleed.is_finite() {
        record.push(("valueBleed", num(bleed)));
    }
    Some(obj(record))
}

/// The most HitLocation entries a 2005 class keeps.
const MAX_HIT_LOCATIONS: usize = 10;

/// A 2005 hull's weak spots as its class reader keeps them: each `HitLocation <collision primitive> <scale>` names
/// one of its model's collision primitives and the scale a round striking it deals; an entry whose primitive the
/// model lacks, or whose scale is 1, is dropped, and at most ten are kept. Each spot carries its primitive's kind,
/// size and placement in the model.
fn hit_locations(pairs: &[(String, String)], model: &Swbf2VehicleModel) -> Vec<Value> {
    let end = pairs.iter().position(|(k, _)| resolve(k).eq_ignore_ascii_case("ChunkSection")).unwrap_or(pairs.len());
    let mut out = Vec::new();
    for (key, value) in &pairs[..end] {
        if !(key.eq_ignore_ascii_case("HitLocation") || key.eq_ignore_ascii_case(&fnv("HitLocation"))) || out.len() >= MAX_HIT_LOCATIONS {
            continue;
        }
        let mut words = value.split_ascii_whitespace();
        let Some(name) = words.next() else { continue };
        let scale = words.next().and_then(leading_number).unwrap_or(1.0);
        let Some(prim) = model.primitives.iter().find(|p| p.name.eq_ignore_ascii_case(name)) else { continue };
        if scale == 1.0 {
            continue;
        }
        out.push(obj(vec![
            ("prim", text(&prim.name.to_ascii_lowercase())),
            ("kind", num(f64::from(prim.kind))),
            ("size", numbers(prim.size)),
            ("matrix", numbers(prim.matrix)),
            ("scale", num(scale)),
        ]));
    }
    out
}

/// The middles of the collision primitives a class marks for missiles to steer for (each `TargetableCollision`),
/// in its model; a name the model lacks is passed over.
fn target_parts(pairs: &[(String, String)], model: &Swbf2VehicleModel) -> Vec<Value> {
    let end = pairs.iter().position(|(k, _)| resolve(k).eq_ignore_ascii_case("ChunkSection")).unwrap_or(pairs.len());
    pairs[..end].iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case("TargetableCollision") || key.eq_ignore_ascii_case(&fnv("TargetableCollision")))
        .filter_map(|(_, name)| model.primitives.iter().find(|p| p.name.eq_ignore_ascii_case(name.trim())))
        .map(|prim| numbers(prim.matrix[12..15].iter().copied()))
        .collect()
}

/// One class's record, the name of its model and, for a walker or flyer, its animation record.
struct Built {
    record: Value,
    model: String,
    animation: Option<(Clips, Value)>,
}

/// Whether two classes' walks move the same joints by the same keys.
fn same_animation(a: Option<&Clips>, b: Option<&Clips>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return a.is_none() && b.is_none() };
    a.list.len() == b.list.len()
        && a.list.iter().zip(&b.list).all(|(a, b)| {
            a.name == b.name && a.fps == b.fps && a.frames_f64() == b.frames_f64() && a.root_motion == b.root_motion
                && a.stride == b.stride && a.tracks == b.tracks && a.data() == b.data()
        })
}

/// A hull class's keys without its debris. A `ChunkSection` only says which piece the following `Chunk*` keys
/// describe: every other key after it still belongs to the hull, or to its open section. Classes may name their
/// speeds, handling, camera, legs, weapons and gunner seats there.
fn hull_keys(pairs: &[(String, String)]) -> Vec<(String, String)> {
    pairs.iter()
        .filter(|(key, _)| !resolve(key).get(..5).is_some_and(|start| start.eq_ignore_ascii_case("Chunk")))
        .cloned()
        .collect()
}

fn class_record(
    name: &str,
    unit: &Value,
    class: &Swbf2VehicleClass,
    pack: &Swbf2VehiclePack,
    bank: Option<&Bank>,
    expc: Option<&Value>,
    floats: &mut Vec<f32>,
    flyers: bool,
) -> Option<Built> {
    let base = unit.get("base").and_then(Value::as_str)?;
    // Terrain hulls use the flyer motion, rig and HUD for both kinds.
    // Keep the source unit's command identity for space transport spawns.
    let base = match base {
        "hover" | "walker" | "commandwalker" => base,
        "flyer" | "commandflyer" if flyers => "flyer",
        _ => return None,
    };
    let written = pairs_of(unit);
    let pairs = hull_keys(&written);
    let seats = seats(&pairs);
    let body = seats.first()?;
    let model = class
        .model
        .clone()
        .or_else(|| body.settings.get("GeometryName").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| name.to_string())
        .to_ascii_lowercase();
    let label = unit.get("displayName").and_then(Value::as_str).map(str::trim).filter(|l| !l.is_empty()).unwrap_or(name);
    let explosion = unit
        .get("explosion")
        .filter(|e| e.as_object().is_some())
        .map_or(Value::Null, crate::battle::coerce_swbf2_explosion);
    let walking = matches!(base, "walker" | "commandwalker");
    let (mut fx, mut animation, mut final_explosion) = (obj(vec![]), None, None);
    let bank_name = body.settings.get("AnimationName").and_then(Value::as_str).unwrap_or(&model).to_ascii_lowercase();
    let mut clips = |actions: &[&str], pack_model: &Swbf2VehicleModel, aimed: &[String]| {
        let bones: Vec<String> = pack_model.skeleton.iter().map(|j| j.name.to_ascii_lowercase()).collect();
        bank.and_then(|b| hull_animation(actions, &bank_name, b, &bones, aimed, floats))
    };
    if base == "flyer" {
        // Its landing gear, gear doors and S-foils.
        animation = pack.collision_model_for(name).and_then(|m| clips(&["takeoff"], m, &[]));
    }
    if walking {
        let pack_model = pack.collision_model_for(name)?;
        let clips = clips(&WALKER_ACTIONS, pack_model, &aimed_nodes(&pairs));
        let speed = body.settings.get("AnimationSpeed").and_then(Value::as_str).and_then(leading_number).unwrap_or(1.0);
        fx = walker_fx(&pairs, clips.as_ref().map(|(c, _)| c), speed, pack_model);
        animation = clips;
        if fx.get("dying").is_some() {
            final_explosion = pairs
                .iter()
                .find(|(k, _)| resolve(k) == "FinalExplosion")
                .and_then(|(_, v)| expc?.get(v).or_else(|| expc?.get(&v.to_ascii_lowercase())))
                .map(crate::battle::coerce_swbf2_explosion);
        }
    }
    let settings = body.settings.clone();
    let mut entries = vec![
        ("base", text(base)),
        ("model", text(&model)),
        ("settings", Value::Object(Rc::new(settings))),
        ("seats", arr(seats.iter().map(|s| seat_value(s, unit)).collect())),
        ("explosion", explosion),
        ("fx", fx),
        ("label", text(label)),
    ];
    if base == "hover" {
        entries.push(("springs", arr(springs(&pairs))));
    }
    if let Some(boost) = boost_record(base, &pairs) {
        entries.push(("boost", boost));
    }
    if walking {
        entries.push(("walk", walk_record(&pairs)));
    }
    if base == "commandwalker" {
        if let Some(post) = command_walker_post(&pairs) {
            entries.push(("commandPost", post));
        }
    }
    if let Some(model) = pack.collision_model_for(name) {
        // Like chunks, these are presentation data. Keep them out of the
        // simulated class keys, which include the whole fx record.
        if walking {
            if let Some(footfalls) = walker_footfalls(&pairs, model) {
                entries.push(("footfalls", footfalls));
            }
        }
        let spots = hit_locations(&pairs, model);
        if !spots.is_empty() {
            entries.push(("hitLocations", arr(spots)));
        }
        let targets = target_parts(&pairs, model);
        if !targets.is_empty() {
            entries.push(("targets", arr(targets)));
        }
    }
    if let Some(blast) = final_explosion {
        entries.push(("finalExplosion", blast));
    }
    // The pieces a wrecked hull throws (VehicleEffects.blowApart). Kept beside `fx`,
    // which the hull's simulated keys carry: presentation only.
    if let Some(chunks) = crate::map::swbf2_chunks(&written) {
        entries.push(("chunks", chunks));
    }
    Some(Built { record: obj(entries), model, animation })
}

/// Local bone transforms in the format shared by the hull and flight rigs.
pub fn vehicle_bones(model: &Swbf2VehicleModel) -> Value {
    let bones: Vec<Value> = model
        .skeleton
        .iter()
        .map(|joint| {
            obj(vec![
                ("name", text(&joint.name.to_ascii_lowercase())),
                ("parent", num(joint.parent.map_or(-1.0, |p| p as f64))),
                ("local", numbers(joint.local)),
            ])
        })
        .collect();
    arr(bones)
}

/// A model's rig as the hull pipeline reads it: its bones, bounds and (none yet) drawn parts.
fn rig(pack: &Swbf2VehiclePack, class: &str, unit: &Value) -> Option<Value> {
    let model = pack.collision_model_for(class)?;
    let mut entries = vec![("bones", vehicle_bones(model))];
    if let Some(drawn) = pack.class(class)?.model.as_deref() {
        entries.push(("drawModel", text(drawn)));
    }
    if let Some(bounds) = unit.get("bounds").filter(|b| b.as_array().is_some()) {
        entries.push(("box", bounds.clone()));
    }
    if let Some(sphere) = unit.get("sphere").filter(|s| s.as_array().is_some()) {
        entries.push(("sphere", sphere.clone()));
    }
    entries.push(("parts", arr(Vec::new())));
    Some(obj(entries))
}

fn collision(pack: &Swbf2VehiclePack, class: &str) -> Option<Value> {
    let mut geometry = pack.collision_geometry_for(class, COLLISION_MASK_ORDNANCE)?;
    if geometry.indices.is_empty() {
        // A class can clear every ordnance target. Retain its contact
        // extents for movement and probes without restoring any shot faces.
        let source = pack.collision_geometry_for(class, 0)?;
        if source.indices.is_empty() {
            return None;
        }
        geometry.positions = source.positions;
    }
    // The meshes come first, then the primitives.
    let masks = (0..geometry.indices.len() / 3).map(|t| f64::from(mask::EVERY | if t < geometry.mesh_triangles { 0 } else { mask::VOLUME }));
    Some(obj(vec![
        ("positions", numbers(geometry.positions.iter().map(|&p| f64::from(p)))),
        ("indices", numbers(geometry.indices.iter().map(|&i| f64::from(i)))),
        ("polygons", numbers(geometry.polygons.iter().map(|&p| f64::from(p)))),
        ("masks", numbers(masks)),
    ]))
}

fn find_unit<'a>(battle: &'a Battle, class: &str) -> Option<(&'a str, &'a Value)> {
    battle.sides.iter().find_map(|side| {
        side.units
            .as_object()?
            .entries()
            .find(|(name, _)| name.eq_ignore_ascii_case(class))
            .map(|(_, def)| (side.name.as_str(), def))
    })
}

/// Bind a hover's optional nine poses to the hull actually drawn. A tenth
/// frame only repeats the last pose. Keep this
/// cosmetic clip out of the simulation's walk and gear animation set.
pub fn hover_fins(battle: &Battle, class: &str, rig: &Value) -> Option<crate::clips::Clip> {
    let (side, unit) = find_unit(battle, class)?;
    let pairs = pairs_of(unit);
    let name = property(&pairs, "FinAnimation")?.trim();
    let bank = property(&pairs, "AnimationName")?.trim();
    let (_, meta, bytes) = battle.swbf2.as_ref()?.side_anim_banks.iter().find(|(n, _, _)| n == side)?;
    let bones: Vec<_> = crate::derived::rig_bones(rig).into_iter().map(|b| b.name.to_ascii_lowercase()).collect();
    let floats = Rc::from(crate::bin_arrays::f32s(bytes).ok()?);
    fin_clip(meta, &floats, bank, name, &bones, &aimed_nodes(&pairs))
}

fn fin_clip(meta: &Value, floats: &Rc<[f32]>, bank: &str, name: &str, bones: &[String], aimed: &[String]) -> Option<crate::clips::Clip> {
    let names = HashMap::from([(zero_hash::crc_hex(name), vec![name.to_string()])]);
    let (clips, _) = load_clips_by_crc(meta, floats, &[bank.to_string()], bones, &names).ok()?;
    let mut clip = clips.list.into_iter().find(|c| c.name == name && c.frames_f64() >= 9.)?;
    for track in &mut clip.tracks {
        if *track >= 0. && bones.get(*track as usize).is_some_and(|n| n == "dummyroot" || aimed.contains(n)) {
            *track = -1.;
        }
    }
    clip.tracks.iter().any(|&t| t >= 0.).then_some(clip)
}

/// Gives a 2005 ground battle its vehicle pack: the pads the mission's layers place, the classes the
/// teams bring to them and each class's record, rig and collision. A battle with no pads or with no
/// craft class it can run keeps `vehicle_def` unset.
pub fn attach(battle: &mut Battle, setup: &TeamSetup) -> Result<(), String> {
    let Some(swbf2) = battle.swbf2.clone() else { return Ok(()) };
    let admission = &swbf2.map_admission;
    // Joined play supplies the script's team names separately from the
    // stand-in mission. Pads need them even without a ground vehicle pack.
    if !admission.has_terrain {
        if let Some(mut world) = battle.world.as_object().cloned() {
            let factions = ["1", "2"].into_iter().zip(&setup.factions)
                .filter_map(|(key, name)| Some((key, text(name.as_deref()?)))).collect();
            world.set("vehicleFactions".into(), obj(factions));
            battle.world = Value::Object(world.into());
        }
    }
    let Some(pack) = admission.vehicle_pack.as_ref() else { return Ok(()) };
    // A map with no terrain flies its craft in the space battlefield; its hulls on the ground stay here.
    let flies_in_hulls = admission.has_terrain;
    let posts: Vec<String> = admission
        .command_posts
        .iter()
        .filter_map(|p| p.get("name").and_then(Value::as_str).map(str::to_ascii_lowercase))
        .collect();
    let mut classes: Vec<(String, Value, String)> = Vec::new();
    let mut rigs: Vec<(String, Value)> = Vec::new();
    let mut collisions: Vec<(String, Value)> = Vec::new();
    let mut animations: Vec<(String, Value)> = Vec::new();
    let mut animation_floats: Vec<f32> = Vec::new();
    let mut played: HashMap<String, Option<Clips>> = HashMap::new();
    let mut banks: HashMap<String, Option<Rc<Bank>>> = HashMap::new();
    let expc = admission.map_classes.as_ref().and_then(|c| c.get("expc"));
    let mut spawns: Vec<Value> = Vec::new();
    for placed in admission.placed.iter().filter(|p| p.base.eq_ignore_ascii_case("vehiclespawn") && !empty_pad(p)) {
        let mut choices: Vec<(Rc<str>, Value)> = Vec::new();
        for (index, team) in [1_u32, 2].into_iter().enumerate() {
            let Some(faction) = setup.factions[index].as_deref() else { continue };
            // Team 1 takes the pad's attacking class and team 2 its defending one (the pads' own
            // keys are the proof: in every mission the side the pad names as attacker is team 1's, whatever
            // `SetAttackingTeam` says); a pad that names only the other role serves the team all the same.
            let Some(name) = pad_class(&placed.properties, faction, team == 1)
                .or_else(|| pad_class(&placed.properties, faction, team != 1)) else { continue };
            if !classes.iter().any(|(known, _, _)| *known == name) {
                let (Some((side, unit)), Some(pack_class)) = (find_unit(battle, &name), pack.class(&name)) else { continue };
                let bank = banks
                    .entry(side.to_string())
                    .or_insert_with(|| {
                        let (_, meta, bytes) = swbf2.side_anim_banks.iter().find(|(n, _, _)| n == side)?;
                        let floats = crate::bin_arrays::f32s(bytes).ok()?;
                        Some(Rc::new(Bank { meta: meta.clone(), floats: Rc::from(floats) }))
                    })
                    .clone();
                let Some(mut built) = class_record(
                    &name, unit, pack_class, pack, bank.as_deref(), expc, &mut animation_floats, flies_in_hulls,
                ) else { continue };
                // Ground templates own a single collision shape and a single
                // animation. Two classes may draw the same model while
                // selecting different pieces, aiming different nodes or
                // walking by different banks.
                if let Some((other, _, _)) = classes.iter().find(|(_, _, model)| *model == built.model) {
                    let first = pack.class(other).expect("admitted class");
                    if first.collision_model != pack_class.collision_model
                        || first.collision_cleared != pack_class.collision_cleared
                        || !same_animation(played.get(&built.model).and_then(Option::as_ref), built.animation.as_ref().map(|(c, _)| c))
                    {
                        built.model = format!("{}/{}", built.model, name);
                        if let Value::Object(record) = &mut built.record {
                            Rc::make_mut(record).set(Rc::from("model"), text(&built.model));
                        }
                    }
                }
                if !rigs.iter().any(|(m, _)| *m == built.model) {
                    let (Some(r), Some(c)) = (rig(pack, &name, unit), collision(pack, &name)) else { continue };
                    rigs.push((built.model.clone(), r));
                    collisions.push((built.model.clone(), c));
                    let (clips, meta) = built.animation.unzip();
                    animations.extend(meta.map(|meta| (built.model.clone(), meta)));
                    played.insert(built.model.clone(), clips);
                }
                classes.push((name.clone(), built.record, built.model));
            }
            if classes.iter().any(|(known, _, _)| *known == name) {
                choices.push((Rc::from(team.to_string().as_str()), text(&name)));
            }
        }
        if choices.is_empty() {
            continue;
        }
        let post = property(&placed.properties, "ControlZone").unwrap_or("").to_ascii_lowercase();
        let post = if posts.contains(&post) { post } else { String::new() };
        let respawn = property(&placed.properties, "SpawnTime").and_then(leading_number).unwrap_or(45.0);
        spawns.push(obj(vec![
            ("name", text(&format!("{}_{}", placed.name, spawns.len()))),
            ("matrix", numbers(placed.matrix)),
            ("team", num(f64::from(placed.team))),
            ("post", text(&post)),
            ("respawnTime", num(respawn)),
            ("decayTime", property(&placed.properties, "DecayTime").and_then(leading_number).map_or(Value::Null, num)),
            ("expireEnemy", property(&placed.properties, "ExpireTimeEnemy").and_then(leading_number).map_or(Value::Null, num)),
            ("expireField", property(&placed.properties, "ExpireTimeField").and_then(leading_number).map_or(Value::Null, num)),
            ("classes", Value::Object(Rc::new(Object::from_written(choices)))),
        ]));
    }
    if classes.is_empty() {
        return Ok(());
    }
    let named = |list: Vec<(String, Value)>| {
        Value::Object(Rc::new(Object::from_written(list.into_iter().map(|(k, v)| (Rc::from(k.as_str()), v)).collect())))
    };
    let class_list = classes.into_iter().map(|(name, record, _)| (name, record)).collect();
    let empty_shape = obj(vec![("positions", arr(Vec::new())), ("indices", arr(Vec::new())), ("polygons", arr(Vec::new()))]);
    battle.vehicle_def = Some(obj(vec![
        ("version", num(1.0)),
        ("animations", named(animations)),
        ("classes", named(class_list)),
        ("spawns", arr(spawns)),
        ("models", named(rigs)),
        ("collision", named(collisions)),
        ("blockers", empty_shape),
        ("extras", obj(vec![])),
        ("effects", obj(vec![])),
        ("textures", obj(vec![])),
    ]));
    let none: Rc<[u8]> = Rc::from(Vec::new());
    battle.vehicle_bufs = Some(VehicleBufs {
        models: none.clone(),
        models_index: none.clone(),
        extras: none.clone(),
        extras_index: none,
        animations: (!animation_floats.is_empty()).then(|| {
            let bytes: Vec<u8> = animation_floats.iter().flat_map(|f| f.to_le_bytes()).collect();
            Rc::from(bytes)
        }),
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn clearing_all_ordnance_keeps_ground_hull_extents_without_shot_triangles() {
        let doc = crate::json::parse(r#"{"version":1,"models":{"tank":{"primitives":[
            {"name":"plate","mask":0,"kind":4,"positions":[[-2,0,0],[1,0,0],[0,1,0]],"indices":[0,1,2]}]},
            "missing":{}},"classes":{"sled":{"model":"tank","collisionCleared":{"plate":16}},
            "absent":{"model":"missing"}}}"#).unwrap();
        let pack = Swbf2VehiclePack::from_value(&doc, "test").unwrap();
        let shape = crate::collision::json_shape(&collision(&pack, "sled").unwrap());
        assert_eq!(shape.positions.len(), 9);
        assert!(shape.indices.is_empty());
        assert!(shape.polygons.is_empty());
        assert!(collision(&pack, "absent").is_none());
    }

    #[test]
    fn a_hulls_primitives_are_marked_as_volumes_and_its_meshes_are_not() {
        let doc = crate::json::parse(r#"{"version":1,"models":{"tank":{
            "meshes":[{"mask":16,"positions":[[0,0,0],[1,0,0],[0,1,0]],"indices":[0,1,2]}],
            "primitives":[{"name":"plate","mask":16,"kind":4,"positions":[[-2,0,0],[1,0,0],[0,1,0]],"indices":[0,1,2,0,2,1]}]}},
            "classes":{"sled":{"model":"tank"}}}"#).unwrap();
        let pack = Swbf2VehiclePack::from_value(&doc, "test").unwrap();
        let shape = crate::collision::json_shape(&collision(&pack, "sled").unwrap());
        assert_eq!(shape.masks, [mask::EVERY, mask::EVERY | mask::VOLUME, mask::EVERY | mask::VOLUME]);
        // The mark hides no triangle from any query.
        for category in [mask::ALL, mask::SOLDIER, mask::VEHICLE, mask::BUILDING, mask::TERRAIN, mask::ORDNANCE, mask::FLYER] {
            assert!(shape.masks.iter().all(|&m| category == mask::ALL || mask::matches(m, category)));
        }
    }

    #[test]
    fn a_pad_brings_the_class_of_a_teams_faction_and_role() {
        let pad = pairs(&[
            ("ClassRepATK", "Zed_Glider"),
            (&fnv("ClassCISDEF"), "zed_crawler"),
            ("ClassRepDEF", "zed_glider_b"),
        ]);
        assert_eq!(pad_class(&pad, "rep", true).as_deref(), Some("zed_glider"));
        assert_eq!(pad_class(&pad, "REP", false).as_deref(), Some("zed_glider_b"));
        assert_eq!(pad_class(&pad, "cis", false).as_deref(), Some("zed_crawler"));
        assert_eq!(pad_class(&pad, "cis", true), None);
        assert_eq!(pad_class(&pad, "imp", true), None);
    }

    #[test]
    fn command_walker_posts_keep_the_chassis_locations_in_authored_order() {
        let pack = crate::json::parse(r#"{"version":1,"models":{"rig":{}},"classes":{"carrier":{"model":"rig"}}}"#).unwrap();
        let pack = Swbf2VehiclePack::from_value(&pack, "test").unwrap();
        let build = |base: &str| {
            let unit = crate::json::parse(&format!(r#"{{"base":"{base}","properties":[
                ["WALKERSECTION","BODY"],["{}","3"],["ValueBleed","17"],
                ["SpawnPointLocation","-4 0 3 355"],["{}","4 0 -3"],["SpawnPointLocation","2 0 0 5"],
                ["WALKERSECTION","TURRET1"],["SpawnPointCount","1"],["SpawnPointLocation","0 8 0 90"]
            ]}}"#, fnv("SpawnPointCount"), fnv("SpawnPointLocation"))).unwrap();
            class_record("carrier", &unit, pack.class("carrier").unwrap(), &pack, None, None, &mut Vec::new(), true).unwrap().record
        };
        let class = build("commandwalker");
        let post = class.get("commandPost").unwrap();
        assert_eq!(post.get("valueBleed").and_then(Value::as_f64), Some(17.));
        let points: Vec<Vec<_>> = post.get("spawnPoints").unwrap().as_array().unwrap().iter()
            .map(|p| p.as_array().unwrap().iter().filter_map(Value::as_f64).collect()).collect();
        assert_eq!(points, [[-4., 0., 3., 355.], [4., 0., -3., 0.], [2., 0., 0., 5.]]);
        assert!(build("walker").get("commandPost").is_none());
    }

    #[test]
    fn command_walker_posts_never_invent_missing_or_invalid_points() {
        for body in [
            pairs(&[("SpawnPointLocation", "5 0 -2")]),
            pairs(&[("SpawnPointCount", "0"), ("SpawnPointLocation", "5 0 -2")]),
            pairs(&[("SpawnPointCount", "3"), ("SpawnPointLocation", "0 NaN 0 45"), ("SpawnPointLocation", "2 0"),
                ("ChunkSection", "piece"), ("SpawnPointLocation", "9 0 0 90")]),
        ] {
            assert!(command_walker_post(&body).is_none());
        }
        let post = command_walker_post(&pairs(&[
            ("SpawnPointCount", "1"), ("SpawnPointLocation", "2 0 3 90"), ("SpawnPointLocation", "5 0 0 45"),
        ])).unwrap();
        assert_eq!(post.get("spawnPoints").unwrap().as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_ground_hull_keeps_the_keys_it_names_after_its_debris() {
        let unit = crate::json::parse(r#"{"base":"walker","properties":[
            ["ControlSection","BODY"],["MaxHealth","900"],
            ["CHUNKSECTION","CHUNK1"],["ChunkGeometryName","piece"],["ChunkSpeed","6"],
            ["MaxSpeed","5"],["BoostSpeed","8"],["StoppedTurnSpeed","0.7"],["EyePointOffset","0 8 0"],["TrackCenter","0 9 -3"],
            ["WeaponSection","1"],["WeaponName","gun"],["AimerNodeName","mount"],["FirePointName","hp_gun"],
            ["CHUNKSECTION","CHUNK2"],["ChunkGeometryName","tail"],
            ["WeaponSection","2"],["WeaponName","tube"],["WeaponAmmo","6"],
            ["LegPair","only"],["TerrainLeft","p_left_pad"],["TerrainRight","p_right_pad"]
        ],"weapons":[{"class":"gun"},{"class":"tube"}]}"#).unwrap();
        let pack = Swbf2VehiclePack::from_value(&crate::json::parse(r#"{"version":1,"classes":{"strider":{"model":"rig"}},"models":{"rig":{
            "skeleton":[{"name":"root"}],"primitives":[
                {"name":"p_left_pad","joint":0,"kind":2,"size":[1,1,0]},{"name":"p_right_pad","joint":0,"kind":2,"size":[1,1,0]}
            ]}}}"#).unwrap(), "test").unwrap();
        let hull = class_record("strider", &unit, pack.class("strider").unwrap(), &pack, None, None, &mut Vec::new(), true).unwrap().record;
        let body = hull.get("seats").unwrap().at(0).unwrap();
        assert_eq!(body.get("weapons").unwrap().as_array().unwrap().len(), 2);
        let view = body.get("settings").unwrap();
        assert_eq!(view.get("EyePointOffset").and_then(Value::as_str), Some("0 8 0"));
        assert_eq!(view.get("TrackCenter").and_then(Value::as_str), Some("0 9 -3"));
        assert!(view.get("ChunkSpeed").is_none());
        assert_eq!(hull.get("walk").unwrap().get("speed").and_then(Value::as_f64), Some(5.0));
        assert_eq!(hull.get("boost").unwrap().get("speed").and_then(Value::as_f64), Some(8.0));
        assert!(hull.get("fx").unwrap().get("legs").is_some());
        assert_eq!(hull.get("chunks").and_then(Value::as_array).map(|c| c.len()), Some(2));
    }

    #[test]
    fn a_ground_flyers_pilot_camera_survives_debris_sections() {
        let unit = crate::json::parse(r#"{"base":"flyer","properties":[
            ["ControlSection","BODY"],["TrackCenter","0 1 0"],["WeaponName","gun"],
            ["CHUNKSECTION","wing"],["ChunkGeometryName","piece"],["ChunkSpeed","6"],["EyePointOffset","0 3 2"],
            ["TrackCenter","0 4 -8"],["TrackOffset","0 2 6"],["MoveTensionZ","4.25"],
            ["ControlSection","rear"],["TrackCenter","0 0 1"]
        ],"weapons":[{"class":"gun"}]}"#).unwrap();
        let craft = class_record("craft", &unit, &Swbf2VehicleClass::default(), &Swbf2VehiclePack::default(),
            None, None, &mut Vec::new(), true).unwrap().record;
        let pilot = craft.get("seats").unwrap().at(0).unwrap();
        let view = pilot.get("settings").unwrap();
        for (key, value) in [("TrackCenter", "0 4 -8"), ("TrackOffset", "0 2 6"), ("EyePointOffset", "0 3 2"),
            ("MoveTensionZ", "4.25")] {
            assert_eq!(view.get(key).and_then(Value::as_str), Some(value), "{key}");
        }
        assert!(view.get("ChunkSpeed").is_none());
        assert_eq!(craft.get("model").and_then(Value::as_str), Some("craft"));
        assert_eq!(pilot.get("weapons").unwrap().as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_ground_flyer_keeps_its_speeds_handling_guns_and_gunner_named_after_debris() {
        let unit = crate::json::parse(r#"{"base":"flyer","properties":[
            ["4cbe283c","BODY"],["MaxSpeed","30"],["WeaponSection","1"],["WeaponName","gun"],
            ["CHUNKSECTION","CHUNK1"],["ChunkGeometryName","piece"],
            ["WeaponSection","2"],["WeaponName","tube"],["WeaponAmmo","6"],
            ["MinSpeed","12"],["MidSpeed","36"],["MaxSpeed","72"],["BoostSpeed","85"],["Acceleraton","30"],
            ["PitchRate","1.25"],["TurnRate","1.0"],["BankAngle","0.8"],["LevelFilter","1.5"],
            ["CHUNKSECTION","CHUNK2"],["ChunkGeometryName","piece2"],
            ["4cbe283c","TURRET1"],["MaxSpeed","10"],["BoostSpeed","11"],["WeaponName","rear_gun"]
        ],"weapons":[{"class":"gun"},{"class":"tube"},{"class":"rear_gun"}]}"#).unwrap();
        let craft = class_record("craft", &unit, &Swbf2VehicleClass::default(), &Swbf2VehiclePack::default(),
            None, None, &mut Vec::new(), true).unwrap().record;
        let settings = craft.get("settings").unwrap();
        for (key, value) in [("MinSpeed", "12"), ("MidSpeed", "36"), ("MaxSpeed", "72"), ("BoostSpeed", "85"),
            ("Acceleraton", "30"), ("PitchRate", "1.25"), ("TurnRate", "1.0"), ("BankAngle", "0.8"),
            ("LevelFilter", "1.5")] {
            assert_eq!(settings.get(key).and_then(Value::as_str), Some(value), "{key}");
        }
        let guns: Vec<_> = craft.get("seats").unwrap().as_array().unwrap().iter()
            .map(|seat| seat.get("weapons").unwrap().as_array().unwrap().len()).collect();
        assert_eq!(guns, [2, 1]);
        assert_eq!(craft.get("chunks").and_then(Value::as_array).map(|c| c.len()), Some(2));
    }

    #[test]
    fn command_flyers_use_the_ground_flight_pipeline_only_on_terrain() {
        let unit = crate::json::parse(r#"{"base":"commandflyer","properties":[
            ["ControlSection","BODY"],["MaxHealth","1500"],["BoostSpeed","90"],
            ["ControlSection","TURRET1"],["WeaponName","gun"]
        ],"weapons":[{"class":"gun"}]}"#).unwrap();
        let class = Swbf2VehicleClass::default();
        let pack = Swbf2VehiclePack::default();
        let build = |terrain| class_record("transport", &unit, &class, &pack, None, None, &mut Vec::new(), terrain);
        assert!(build(false).is_none());
        let hull = build(true).unwrap().record;
        assert_eq!(hull.get("base").unwrap().as_str(), Some("flyer"));
        assert_eq!(hull.get("boost").unwrap().get("speed").unwrap().as_f64(), Some(90.0));
        let seats = hull.get("seats").unwrap().as_array().unwrap();
        assert_eq!(seats.len(), 2);
        assert_eq!(seats[1].get("weapons").unwrap().at(0).unwrap().get("class").unwrap().as_str(), Some("gun"));
        assert_eq!(unit.get("base").unwrap().as_str(), Some("commandflyer"));
    }

    #[test]
    fn a_vehicle_position_of_another_role_begins_the_next_seat_when_no_section_does() {
        // A rider named for two positions before any weapon is one seat.
        let rider = seats(&pairs(&[
            ("VehiclePosition", "common.vehiclepositions.pilot"),
            ("VehiclePosition", "common.vehiclepositions.gunner"),
            ("WeaponSection", "1"),
            ("WeaponName", "zed_laser"),
            ("WeaponSection", "2"),
            ("WeaponName", "zed_cannon"),
        ]));
        assert_eq!(rider.len(), 1);
        assert_eq!(rider[0].weapons.len(), 2);
        let props = pairs(&[
            ("VehiclePosition", "common.vehiclepositions.pilot"),
            ("WeaponSection", "1"),
            ("WeaponName", "zed_nose"),
            ("VehiclePosition", "common.vehicleposition.pilot"),
            ("WeaponSection", "2"),
            ("WeaponName", "zed_wing"),
            ("VehiclePosition", "common.vehiclepositions.gunner"),
            ("PitchLimits", "-15 15"),
            ("WeaponName", "zed_top"),
            ("VehiclePosition", "common.vehiclepositions.gunner"),
            ("VehiclePosition", "common.vehiclepositions.rear"),
            ("YawLimits", "120 240"),
            ("WeaponName", "zed_rear"),
        ]);
        let seats = seats(&props);
        let weapons: Vec<Vec<Option<&str>>> = seats.iter().map(|s| s.weapons.iter().map(|w| w.class.as_deref()).collect()).collect();
        assert_eq!(weapons, vec![vec![Some("zed_nose"), Some("zed_wing")], vec![Some("zed_top")], vec![Some("zed_rear")]]);
        assert_eq!(seats[1].settings.get("PitchLimits").and_then(Value::as_str), Some("-15 15"));
        assert_eq!(seats[2].settings.get("YawLimits").and_then(Value::as_str), Some("120 240"));
        // Each seat's own place is exported beside its settings, never a weapon's singular one.
        let places: Vec<Option<String>> = seats
            .iter()
            .map(|seat| seat_value(seat, &Value::Null).get("position").and_then(Value::as_str).map(str::to_string))
            .collect();
        assert_eq!(
            places,
            vec![
                Some("common.vehiclepositions.pilot".to_string()),
                Some("common.vehiclepositions.gunner".to_string()),
                Some("common.vehiclepositions.rear".to_string()),
            ]
        );
    }

    #[test]
    fn later_scalar_wins_within_its_control_section() {
        let seats = seats(&pairs(&[
            ("TurnRate", "2.3"), ("TurnRate", "3.7"),
            ("ControlSection", "turret"), ("TurnRate", "0.9"),
        ]));
        assert_eq!(seats[0].settings.get("TurnRate").and_then(Value::as_str), Some("3.7"));
        assert_eq!(seats[1].settings.get("TurnRate").and_then(Value::as_str), Some("0.9"));
    }

    #[test]
    fn hull_health_after_an_implicit_second_rider_still_belongs_to_the_body() {
        let seats = seats(&pairs(&[
            ("VehiclePosition", "common.vehiclepositions.pilot"),
            ("WeaponName", "invented_nose"),
            ("VehiclePosition", "common.vehiclepositions.observer"),
            ("MaxHealth", "4321"),
            ("ControlSection", "TURRET"),
            ("MaxHealth", "123"),
            ("ChunkSection", "tail"),
            ("MaxHealth", "17"),
        ]));
        assert_eq!(seats.len(), 3);
        assert_eq!(seats[0].settings.get("MaxHealth").and_then(Value::as_str), Some("4321"));
        assert_eq!(seats[2].settings.get("MaxHealth").and_then(Value::as_str), Some("123"));
    }

    #[test]
    fn seats_keep_their_own_health_camera_keys_and_weapon_aimers() {
        let hash = fnv("AddSpringBody");
        let props = pairs(&[
            ("MaxHealth", "900"),
            ("4cbe283c", "BODY"),
            ("MaxHealth", "1000"),
            ("PitchLimits", "-7 12"),
            ("PitchLimits", "-5 20"),
            ("WeaponName", "zed_cannon"),
            ("WeaponAmmo", "0"),
            ("AimerNodeName", "gun_a"),
            ("FirePointName", "hp_a"),
            ("NextAimer", ""),
            ("AimerNodeName", "gun_b"),
            ("AimerYawLimits", "-30 30"),
            ("BarrelNodeName", "barrel_b"),
            ("BarrelLength", "2.0"),
            ("4cbe283c", "TURRET1"),
            ("WeaponName", "zed_turret_gun"),
            ("FirePointName", "hp_t"),
            (&hash, "0.0 0.5 2.0 1.5"),
        ]);
        let seats = seats(&props);
        assert_eq!(seats.len(), 2);
        assert_eq!(seats[0].name, "BODY");
        assert_eq!(seats[0].settings.get("MaxHealth").and_then(Value::as_str), Some("1000"));
        assert_eq!(seats[0].settings.get("PitchLimits").and_then(Value::as_str), Some("-5 20"));
        let gun = &seats[0].weapons[0];
        assert_eq!(gun.class.as_deref(), Some("zed_cannon"));
        assert_eq!(gun.aimers.len(), 2);
        assert_eq!(gun.aimers[0].node.as_deref(), Some("gun_a"));
        assert_eq!(gun.aimers[0].fire_point.as_deref(), Some("hp_a"));
        assert_eq!(gun.aimers[1].barrels.len(), 1);
        assert_eq!(seats[1].name, "TURRET1");
        // A fire point that names no aimer node and no barrel aims nothing: it is the seat's.
        assert!(seats[1].weapons[0].aimers.is_empty());
        assert_eq!(seats[1].settings.get("FirePointName").and_then(Value::as_str), Some("hp_t"));
    }

    fn invented_walker_model() -> Swbf2VehicleModel {
        let prim = |name: &str, kind: u8, size: [f64; 3], at: [f64; 3]| crate::vehicle_pack::Swbf2VehiclePrimitive {
            name: name.into(),
            parent: String::new(),
            joint: None,
            kind,
            size,
            matrix: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, at[0], at[1], at[2], 1.0],
            mask: 8,
            collides_with: Vec::new(),
            positions: Vec::new(),
            indices: Vec::new(),
        };
        Swbf2VehicleModel {
            name: "zed_walker".into(),
            primitives: vec![
                prim("p_left_pad", 0, [0.5, 0.0, 0.0], [-1.0, 1.5, 0.25]),
                prim("p_right_pad", 4, [1.0, 2.0, 1.0], [1.0, 2.0, 0.25]),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn walker_footfalls_keep_the_authored_slots_and_follow_the_animated_bones() {
        let doc = crate::json::parse(r#"{"version":1,"classes":{"carrier":{"model":"rig"}},"models":{"rig":{
            "skeleton":[{"name":"heel","matrix":[0,1,0,0,-1,0,0,0,0,0,1,0,4,2,0,1]},{"name":"toe"}],
            "primitives":[
                {"name":"ball","joint":1,"kind":0,"size":[0.25,0,0],"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,0,1,0,1]},
                {"name":"pad","joint":0,"kind":2,"size":[1,4,0],"matrix":[1,0,0,0,0,1,0,0,0,0,1,0,3,4,2,1]}
            ]}}}"#).unwrap();
        let pack = Swbf2VehiclePack::from_value(&doc, "test").unwrap();
        let unit = crate::json::parse(&format!(r#"{{"base":"commandwalker","properties":[
            ["WalkerSection","BODY"],["TerrainCollision","PAD"],["{}","ball"],
            ["StompEffect","dust"],["ChunkSection","wreck"],["ChunkTerrainCollisions","wreck_part"],
            ["StompDetectionType","1"],["StompThreshold","0.35"],["{}","0.75"],
            ["FootstepSound0","tap"],["{}","thud"]
        ]}}"#, fnv("TerrainCollision"), fnv("HydraulicSoundHeight"), fnv("FootstepSound1"))).unwrap();
        let class = class_record("carrier", &unit, pack.class("carrier").unwrap(), &pack, None, None, &mut Vec::new(), true).unwrap().record;
        assert!(class.get("fx").unwrap().get("feet").is_none());
        let cues = class.get("footfalls").unwrap();
        let feet = cues.get("feet").unwrap().as_array().unwrap();
        assert_eq!(feet.len(), 2);
        let bottom = |i: usize| feet[i].get("bottom").unwrap().as_array().unwrap().iter().filter_map(Value::as_f64).collect::<Vec<_>>();
        // The pad touches (3, 2, 2) in the bind pose. It moves with the rotated heel.
        assert_eq!(feet[0].get("bone").and_then(Value::as_str), Some("heel"));
        assert_eq!(bottom(0), [0., 1., 2.]);
        assert_eq!(feet[1].get("bone").and_then(Value::as_str), Some("toe"));
        assert_eq!(bottom(1), [0., 0.75, 0.]);
        let stomp = cues.get("stomp").unwrap();
        assert_eq!(stomp.get("effect").and_then(Value::as_str), Some("dust"));
        assert_eq!(stomp.get("detection").and_then(Value::as_f64), Some(1.));
        assert_eq!(stomp.get("threshold").and_then(Value::as_f64), Some(0.35));
        assert_eq!(stomp.get("hydraulic").and_then(Value::as_f64), Some(0.75));
        let model = pack.collision_model_for("carrier").unwrap();
        let mut slots = pairs(&[("TerrainCollision", "pad"), ("TerrainCollision", "ball"), ("FootstepSound0", "tap")]);
        assert!(walker_footfalls(&slots, model).is_none());
        slots.push(("FootstepSound4".into(), "thud".into()));
        assert!(walker_footfalls(&slots, model).is_none());
        slots[3].0 = "FootstepSound1".into();
        assert!(walker_footfalls(&slots, model).is_some());
        let mut broken = model.clone();
        broken.skeleton[0].matrix = [0.; 16];
        assert!(walker_footfalls(&slots, &broken).is_none());
        slots[0].1 = "absent".into();
        assert!(walker_footfalls(&slots, model).is_none());
    }

    #[test]
    fn a_walkers_leg_pairs_name_their_feet_and_where_each_foots_bottom_meets_the_ground() {
        let model = invented_walker_model();
        let props = pairs(&[
            ("LegPairCount", "1"),
            ("2aea4add", "front_pair"),
            ("TerrainLeft", "P_Left_Pad"),
            ("LegBoneLeft", "bone_left_thigh"),
            ("FootBoneLeft", "bone_left_foot"),
            ("TerrainRight", "p_right_pad"),
            ("LegBoneRight", "bone_right_thigh"),
            ("LegRayHitLength", "3.5"),
            ("WalkerOrientRoll", "1"),
        ]);
        let legs = leg_pairs(&props, &model).expect("a pair whose feet the model has");
        assert_eq!(legs.get("rayLength").and_then(Value::as_f64), Some(3.5));
        assert_eq!(legs.get("width").and_then(Value::as_f64), Some(1.0));
        assert!(matches!(legs.get("orientRoll"), Some(Value::Bool(true))));
        let pair = legs.get("pairs").unwrap().at(0).unwrap();
        assert_eq!(pair.get("name").and_then(Value::as_str), Some("front_pair"));
        let at = |side: &str| -> Vec<f64> { pair.get(side).unwrap().get("at").unwrap().as_array().unwrap().iter().filter_map(Value::as_f64).collect() };
        // A sphere's height is its diameter: the bottom lies a radius below its centre.
        assert_eq!(at("left"), [-1.0, 1.0, 0.25]);
        // A box's height is its second size.
        assert_eq!(at("right"), [1.0, 1.0, 0.25]);
        assert_eq!(pair.get("left").unwrap().get("leg").and_then(Value::as_str), Some("bone_left_thigh"));
        // A pair whose foot the model lacks gives no legs at all.
        assert!(leg_pairs(&pairs(&[("2aea4add", "back"), ("TerrainLeft", "p_missing"), ("TerrainRight", "p_right_pad")]), &model).is_none());
        assert!(leg_pairs(&pairs(&[("MaxSpeed", "5")]), &model).is_none());
        // Most class files spell the pair's key out.
        let spelled = leg_pairs(&pairs(&[("WalkerLegPair", "LEGS"), ("TerrainLeft", "p_left_pad"), ("TerrainRight", "p_right_pad")]), &model)
            .expect("a pair named in plain text");
        assert_eq!(spelled.get("pairs").unwrap().at(0).unwrap().get("name").and_then(Value::as_str), Some("LEGS"));
    }

    #[test]
    fn a_weapon_sections_number_is_the_weapons_place_in_its_seat() {
        let seats = seats(&pairs(&[
            ("WeaponName", "zed_cannon"),
            ("WeaponSection", "1"),
            ("AimerNodeName", "left"),
            ("NextAimer", "-"),
            ("AimerNodeName", "right"),
            ("WeaponSection", "2"),
            ("AimerNodeName", "left"),
            ("WeaponName", "zed_bomb"),
            ("ControlSection", "TURRET1"),
            ("WeaponSection", "1"),
            ("WeaponName", "zed_tail"),
        ]));
        let shape: Vec<Vec<(Option<&str>, usize)>> =
            seats.iter().map(|s| s.weapons.iter().map(|w| (w.class.as_deref(), w.aimers.len())).collect()).collect();
        assert_eq!(shape, vec![vec![(Some("zed_cannon"), 2), (Some("zed_bomb"), 1)], vec![(Some("zed_tail"), 0)]]);
    }

    #[test]
    fn a_barrel_that_names_no_node_is_the_aimers_own() {
        let barrel_of = |props: &[(&str, &str)]| -> Vec<Vec<(String, String)>> {
            let seats = seats(&pairs(props));
            seats[0].weapons[0].aimers.iter().flat_map(|a| a.barrels.clone()).collect()
        };
        let text = |list: &[(&str, &str)]| -> Vec<(String, String)> { list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        // Only a recoil: the aimer's node is the muzzle and kicks by it.
        assert_eq!(
            barrel_of(&[("WeaponName", "zed_gun"), ("AimerNodeName", "hp_gun_l"), ("BarrelRecoil", "0.2")]),
            vec![text(&[("BarrelRecoil", "0.2"), ("BarrelNodeName", "hp_gun_l")])]
        );
        // Only a length beside the aimer's own fire point: it fires from that point, with no invented kick.
        assert_eq!(
            barrel_of(&[("WeaponName", "zed_gun"), ("AimerNodeName", "gun"), ("FirePointName", "hp_fire"), ("BarrelLength", "2.0")]),
            vec![text(&[("BarrelLength", "2.0"), ("BarrelNodeName", "gun"), ("FirePointName", "hp_fire"), ("BarrelRecoil", "0")])]
        );
        // A named barrel is left as it is.
        assert_eq!(
            barrel_of(&[("WeaponName", "zed_gun"), ("AimerNodeName", "turret"), ("BarrelNodeName", "barrel_a"), ("BarrelRecoil", "0.3")]),
            vec![text(&[("BarrelNodeName", "barrel_a"), ("BarrelRecoil", "0.3")])]
        );
    }

    #[test]
    fn a_placed_gun_uses_the_stated_kick_or_a_quarter_of_the_barrel_length() {
        let kicking = |props: &[(&str, &str)]| kicking_barrels(&pairs(props), "zed_gun");
        let barrel = |node: &str, fire_point: Option<&str>, recoil: f64| KickingBarrel {
            node: node.into(),
            fire_point: fire_point.map(str::to_string),
            recoil,
        };
        // Two barrels, with the keys spelled out and as hashes.
        let recoil = fnv("BarrelRecoil");
        assert_eq!(
            kicking(&[
                ("WeaponName", "zed_gun"),
                ("AimerNodeName", "aimer"),
                ("BarrelNodeName", "barrel_l"),
                ("BarrelRecoil", "0.25"),
                ("FirePointName", "hp_l"),
                ("NextBarrel", "-"),
                (&fnv("BarrelNodeName"), "barrel_r"),
                (&recoil, "0.5"),
                ("FirePointName", "hp_r"),
            ]),
            [
                barrel("barrel_l", Some("hp_l"), 0.25),
                barrel("barrel_r", Some("hp_r"), 0.5)
            ]
        );
        // The aimer's fire point is its only barrel's.
        assert_eq!(
            kicking(&[
                ("AimerNodeName", "aimer"),
                ("FirePointName", "hp"),
                ("BarrelNodeName", "barrel"),
                ("BarrelRecoil", "0.3")
            ]),
            [barrel("barrel", Some("hp"), 0.3)]
        );
        // A length alone kicks a quarter of it, with a fire point or without.
        assert_eq!(
            kicking(&[("AimerNodeName", "aimer"), ("BarrelNodeName", "barrel"), ("BarrelLength", "2.0")]),
            [barrel("barrel", None, 0.5)]
        );
        assert_eq!(
            kicking(&[
                ("AimerNodeName", "aimer"), ("BarrelNodeName", "barrel"), ("BarrelLength", "1.0"), ("FirePointName", "hp"),
                ("NextBarrel", "-"), ("BarrelNodeName", "barrel_b"), ("BarrelLength", "2.0"), ("BarrelRecoil", "0.18"),
            ]),
            [barrel("barrel", Some("hp"), 0.25), barrel("barrel_b", None, 0.18)]
        );
        // No barrel named, neither recoil nor length given, or a recoil of 0: nothing moves.
        for still in [
            &[("AimerNodeName", "aimer"), ("BarrelRecoil", "0.3")][..],
            &[
                ("AimerNodeName", "aimer"),
                ("BarrelNodeName", "barrel"),
            ],
            &[
                ("AimerNodeName", "aimer"),
                ("BarrelNodeName", "barrel"),
                ("BarrelLength", "2.0"),
                ("BarrelRecoil", "0.0"),
            ],
        ] {
            assert!(kicking(still).is_empty(), "{still:?}");
        }
    }

    #[test]
    fn a_placed_gun_kicks_no_barrel_of_a_weapon_it_does_not_fire() {
        // The main gun gives no recoil; the second weapon's barrel has one.
        let mut class = pairs(&[
            ("WeaponSection", "1"),
            ("WeaponName", "zed_main"),
            ("AimerNodeName", "aimer"),
            ("BarrelNodeName", "barrel_main"),
            ("FirePointName", "hp_main"),
            ("WeaponSection", "2"),
            ("WeaponName", "zed_second"),
            ("AimerNodeName", "aimer"),
            ("BarrelNodeName", "barrel_second"),
            ("BarrelRecoil", "0.4"),
            ("FirePointName", "hp_second"),
        ]);
        let second = KickingBarrel {
            node: "barrel_second".into(),
            fire_point: Some("hp_second".into()),
            recoil: 0.4,
        };
        assert!(kicking_barrels(&class, "zed_main").is_empty());
        assert_eq!(kicking_barrels(&class, "ZED_Second"), std::slice::from_ref(&second));
        assert!(kicking_barrels(&class, "").is_empty());
        // An aimer above both weapons could be either's, so it is neither's.
        class.splice(
            0..0,
            pairs(&[
                ("AimerNodeName", "aimer"),
                ("BarrelNodeName", "barrel_loose"),
                ("BarrelRecoil", "0.2"),
            ]),
        );
        assert!(kicking_barrels(&class, "zed_main").is_empty());
        assert_eq!(kicking_barrels(&class, "zed_second"), [second]);
        // Above the only weapon, it is that weapon's.
        class.truncate(5);
        let loose = kicking_barrels(&class, "zed_main");
        assert_eq!(loose.len(), 1);
        assert_eq!(loose[0].node, "barrel_loose");
    }

    #[test]
    fn fire_points_named_after_an_aimer_are_more_of_its_muzzles() {
        let seats = seats(&pairs(&[
            ("WeaponName", "zed_missile"),
            ("AimerNodeName", "aimer_rack"),
            ("FirePointName", "hp_tube_1"),
            ("NextAimer", "-"),
            ("FirePointName", "hp_tube_2"),
            ("NextAimer", "-"),
            ("FirePointName", "hp_tube_3"),
        ]));
        let aimers = &seats[0].weapons[0].aimers;
        assert_eq!(aimers.len(), 1);
        let points: Vec<&str> = aimers[0]
            .barrels
            .iter()
            .filter_map(|b| b.iter().find(|(k, _)| k == "FirePointName").map(|(_, v)| v.as_str()))
            .collect();
        assert_eq!(points, ["hp_tube_1", "hp_tube_2", "hp_tube_3"]);
    }

    #[test]
    fn a_hulls_weak_spots_name_its_collision_primitives_and_their_scales() {
        let model = invented_walker_model();
        let spots = hit_locations(&pairs(&[
            ("HitLocation", "P_Right_Pad 4.0"),
            (&fnv("HitLocation"), "p_missing 3.0"),
            ("HitLocation", "p_left_pad 1.0"),
            ("ChunkSection", "c"),
            ("HitLocation", "p_left_pad 9.0"),
        ]), &model);
        assert_eq!(spots.len(), 1, "only the primitive the model has, with a scale other than 1, before the chunks");
        let spot = &spots[0];
        assert_eq!(spot.get("prim").and_then(Value::as_str), Some("p_right_pad"));
        assert_eq!(spot.get("scale").and_then(Value::as_f64), Some(4.0));
        assert_eq!(spot.get("kind").and_then(Value::as_f64), Some(4.0));
        let at: Vec<f64> = spot.get("matrix").unwrap().as_array().unwrap().iter().filter_map(Value::as_f64).collect();
        assert_eq!(&at[12..15], &[1.0, 2.0, 0.25]);
    }

    #[test]
    fn a_hulls_missile_targets_are_the_middles_of_the_parts_it_marks() {
        let model = invented_walker_model();
        let parts = target_parts(&pairs(&[
            ("TargetableCollision", "P_Right_Pad"),
            ("TargetableCollision", "p_missing"),
            ("OrdnanceCollision", "p_left_pad"),
            ("ChunkSection", "c"),
            (&fnv("TargetableCollision"), "p_left_pad"),
        ]), &model);
        assert_eq!(parts.len(), 1, "only a marked part the model has, before the chunks");
        let at: Vec<f64> = parts[0].as_array().unwrap().iter().filter_map(Value::as_f64).collect();
        assert_eq!(at, [1.0, 2.0, 0.25]);
    }

    #[test]
    fn a_walker_walks_at_its_class_speed_and_steps_sideways_at_its_strafe_speed() {
        let walk = walk_record(&pairs(&[("MaxSpeed", "5.0"), ("MaxStrafeSpeed", "3.5"), ("ChunkSection", "c"), ("MaxSpeed", "99")]));
        assert_eq!((walk.get("speed").and_then(Value::as_f64), walk.get("strafe").and_then(Value::as_f64)), (Some(5.0), Some(3.5)));
        let still = walk_record(&pairs(&[("Acceleraton", "2")]));
        assert_eq!((still.get("speed").and_then(Value::as_f64), still.get("strafe").and_then(Value::as_f64)), (None, Some(0.0)));
    }

    #[test]
    fn a_walker_turns_at_its_class_turn_speeds_or_the_readers_defaults() {
        let turn = |walk: &Value| walk.get("turn").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_f64).collect::<Vec<f64>>();
        let atrt = walk_record(&pairs(&[("StoppedTurnSpeed", "0.8"), ("ForwardTurnSpeed", "0.6"), ("BoostTurnSpeed", "0.4"), ("MaxTurnSpeed", "2.0")]));
        assert_eq!(turn(&atrt), [0.8, 0.6, 0.4]);
        let atte = walk_record(&pairs(&[("StoppedTurnSpeed", "0.13"), ("ForwardTurnSpeed", "0.13")]));
        assert_eq!(turn(&atte), [0.13, 0.13, 0.01]);
    }

    #[test]
    fn a_ground_hulls_boost_comes_from_its_own_class_numbers() {
        let field = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64);
        let hover = boost_record("hover", &pairs(&[
            ("ForwardSpeed", "11"), ("BoostSpeed", "23"), ("BoostAcceleration", "77"), ("EnergyBar", "40"),
            (&fnv("EnergyBoostDrain"), "16"), ("EnergyAutoRestore", "6"), ("EnergyMinSprint", "55"),
            ("CHUNKSECTION", "CHUNK1"), ("BoostSpeed", "999"),
        ]))
        .expect("a hover with a boost speed boosts");
        assert_eq!(field(&hover, "speed"), Some(23.0));
        assert_eq!(field(&hover, "acceleration"), Some(77.0));
        // A threshold named after the bar raises a bar below it; a bar named after the threshold lowers it.
        assert_eq!((field(&hover, "bar"), field(&hover, "threshold")), (Some(55.0), Some(55.0)));
        let lowered = boost_record("hover", &pairs(&[("BoostSpeed", "9"), ("EnergyOverheat", "30"), ("EnergyBar", "25")])).unwrap();
        assert_eq!((field(&lowered, "bar"), field(&lowered, "threshold")), (Some(25.0), Some(25.0)));
        assert_eq!(field(&hover, "drain"), Some(16.0));
        assert_eq!(field(&hover, "restore"), Some(6.0));
        // Unset energy keys take the class reader's defaults.
        let plain = boost_record("hover", &pairs(&[("BoostSpeed", "9")])).unwrap();
        assert_eq!((field(&plain, "bar"), field(&plain, "threshold"), field(&plain, "drain")), (Some(100.0), Some(20.0), Some(0.0)));
        assert!(boost_record("hover", &pairs(&[("ForwardSpeed", "11")])).is_none());
        // A walker boosts only above its walking speed, and has no boost acceleration of its own.
        let walker = boost_record("walker", &pairs(&[("MaxSpeed", "4"), ("BoostSpeed", "7"), ("BoostAcceleration", "50")])).unwrap();
        assert_eq!((field(&walker, "speed"), field(&walker, "acceleration")), (Some(7.0), None));
        assert!(boost_record("walker", &pairs(&[("MaxSpeed", "4"), ("BoostSpeed", "4")])).is_none());
    }

    #[test]
    fn a_spelled_out_pilot_exposure_reaches_the_key_the_rider_reads() {
        let seats = seats(&pairs(&[("PilotPosition", "hp_pilot"), ("IsPilotExposed", "0"), ("ControlSection", "TURRET"), ("2b60e217", "1")]));
        assert_eq!(seats[0].settings.get(PILOT_EXPOSED).and_then(Value::as_str), Some("0"));
        assert_eq!(seats[1].settings.get(PILOT_EXPOSED).and_then(Value::as_str), Some("1"));
        assert_eq!(fnv("IsPilotExposed"), PILOT_EXPOSED);
    }

    #[test]
    fn walker_section_keeps_camera_keys_on_their_own_seat_without_losing_hull_health() {
        let force_hash = fnv("ForceMode");
        let seats = seats(&pairs(&[
            ("WALKERSECTION", "BODY"),
            ("VehiclePosition", "common.vehiclepositions.pilot"),
            ("ThirdPersonFOV", "60"),
            ("WeaponName", "zed_front"),
            ("WALKERSECTION", "TURRET1"),
            ("ThirdPersonFOV", "55"),
            ("VehiclePosition", "common.vehiclepositions.gunner"),
            (&force_hash, "1"),
            ("WeaponName", "zed_rear"),
            ("MaxHealth", "7500"),
        ]));
        assert_eq!(seats.len(), 2);
        assert_eq!(seats[0].settings.get("ThirdPersonFOV").and_then(Value::as_str), Some("60"));
        assert_eq!(seats[0].settings.get("MaxHealth").and_then(Value::as_str), Some("7500"));
        assert_eq!(seats[1].settings.get("ThirdPersonFOV").and_then(Value::as_str), Some("55"));
        assert_eq!(seats[1].settings.get("ForceMode").and_then(Value::as_str), Some("1"));
    }

    #[test]
    fn an_aimers_fire_point_counts_under_either_of_its_two_names() {
        let seats = seats(&pairs(&[
            ("WeaponName", "zed_cannon"),
            ("AimerNodeName", "aimer_left"),
            ("FirePoint", "hp_gun_1"),
            ("NextAimer", "-"),
            ("AimerNodeName", "aimer_right"),
            ("0df83e75", "hp_gun_2"),
        ]));
        let points: Vec<Option<&str>> = seats[0].weapons[0].aimers.iter().map(|a| a.fire_point.as_deref()).collect();
        assert_eq!(points, [Some("hp_gun_1"), Some("hp_gun_2")]);
    }

    #[test]
    fn a_walker_dies_over_its_death_clip_and_its_blast_goes_off_where_the_class_says() {
        let model = invented_walker_model();
        let props = pairs(&[
            ("ExplosionOffset", "0.0 4.5 1.0"),
            ("DeathAnimationExplosion", "zed_spark_a"),
            ("DeathAnimationExplosion", "zed_spark_b"),
            ("DeathAnimationExplosionTime", "0.8"),
            ("FinalExplosionOffset", "0.0 2.5 0.5"),
        ]);
        let clip = |name: &str, frames: f64| crate::clips::Clip {
            name: name.into(),
            fps: 30.0,
            frames: Value::Number(frames),
            tracks: vec![0.0],
            floats: Rc::from(vec![0.0f32; 7]),
            start: 0,
            end: 7,
            duration: 1.0,
            root_motion: false,
            stride: 0.0,
            speed: 0.0,
        };
        let clips = Clips { list: vec![clip("idle", 10.0), clip("death01", 90.0)] };
        let fx = walker_fx(&props, Some(&clips), 2.0, &model);
        assert_eq!(fx.get("explosionOffset").unwrap().as_array().unwrap().iter().filter_map(Value::as_f64).collect::<Vec<_>>(), [0.0, 4.5, 1.0]);
        let dying = fx.get("dying").expect("a walker with a death clip dies over it");
        assert_eq!(dying.get("span").and_then(Value::as_f64), Some(1.5));
        assert_eq!(dying.get("interval").and_then(Value::as_f64), Some(0.8));
        assert_eq!(dying.get("effects").and_then(Value::as_array).map(<[Value]>::len), Some(2));
        assert_eq!(dying.get("finalOffset").unwrap().as_array().unwrap().iter().filter_map(Value::as_f64).collect::<Vec<_>>(), [0.0, 2.5, 0.5]);
        // Without a death clip it is gone at once, as every other hull is.
        assert!(walker_fx(&props, None, 1.0, &model).get("dying").is_none());
    }

    #[test]
    fn the_hover_fin_bank_binds_by_name_and_leaves_the_gun_alone() {
        // One stock hover's bank ends with its last pose twice.
        for (frames, bound) in [(9, true), (10, true), (8, false)] {
            fin_bank(frames, bound);
        }
    }

    fn fin_bank(frames: usize, bound: bool) {
        let meta = crate::json::parse(&format!(
            r#"{{"fps":30,"banks":{{"body":{{"clips":[{{"crc":"{}","frames":{frames},"offset":0,"flags":0,"tracks":["{}","{}"]}}]}}}}}}"#,
            zero_hash::crc_hex("steer"), zero_hash::crc_hex("fin"), zero_hash::crc_hex("gun"))).unwrap();
        let floats: Rc<[f32]> = Rc::from(vec![0.; frames * 2 * 7]);
        let bones = ["gun".into(), "fin".into()];
        let aimed = ["gun".into()];
        let pairs = vec![(fnv("FinAnimation"), "steer".to_string())];
        let name = property(&pairs, "FinAnimation").unwrap();
        let clip = fin_clip(&meta, &floats, "body", name, &bones, &aimed);
        assert_eq!(clip.is_some(), bound);
        let Some(clip) = clip else { return };
        assert_eq!(clip.tracks, [1., -1.]);
        assert!(fin_clip(&meta, &floats, "body", "other", &bones, &aimed).is_none());
    }

    #[test]
    fn a_flyer_brings_the_takeoff_clip_that_moves_its_gear() {
        let unit = crate::json::parse(r#"{"base":"flyer","properties":[["FlyerSection","BODY"],["AnimationName","Glider"],["MaxSpeed","50"]]}"#).unwrap();
        let pack = Swbf2VehiclePack::from_value(&crate::json::parse(r#"{"version":1,"classes":{"kite":{"model":"rig"}},"models":{"rig":{
            "skeleton":[{"name":"dummyroot"},{"name":"foil","parent":0}],"primitives":[]}}}"#).unwrap(), "test").unwrap();
        let bank = Bank { meta: crate::json::parse(&format!(
            r#"{{"fps":30,"banks":{{"glider":{{"clips":[{{"crc":"{}","frames":2,"offset":0,"flags":0,"tracks":["{}"]}}]}}}}}}"#,
            zero_hash::crc_hex("takeoff"), zero_hash::crc_hex("foil"))).unwrap(), floats: Rc::from(vec![0.5f32; 14]) };
        let mut floats = Vec::new();
        let built = class_record("kite", &unit, pack.class("kite").unwrap(), &pack, Some(&bank), None, &mut floats, true).unwrap();
        let (clips, _) = built.animation.expect("its gear clip");
        assert_eq!(clips.get("takeoff").unwrap().tracks, [1.0]);
        assert_eq!(floats.len(), 14);
        assert!(class_record("kite", &unit, pack.class("kite").unwrap(), &pack, None, None, &mut Vec::new(), true).unwrap().animation.is_none());
    }

    #[test]
    fn a_walkers_clips_leave_the_nodes_its_guns_turn_and_slide_to_the_aim() {
        let props = pairs(&[
            ("WALKERSECTION", "BODY"),
            ("AimerNodeName", "Zed_Nose_Gun"),
            ("WALKERSECTION", "TURRET1"),
            ("TurretNodeName", "zed_dome_y"),
            ("AimerNodeName", "zed_dome_x"),
            ("BarrelNodeName", "zed_dome_barrel"),
            ("CHUNKSECTION", "CHUNK1"),
            ("AimerNodeName", "zed_chunk_bone"),
        ]);
        let aimed = aimed_nodes(&props);
        assert_eq!(aimed, ["zed_nose_gun", "zed_dome_y", "zed_dome_x", "zed_dome_barrel"]);
        let bones: Vec<String> =
            ["zed_root", "zed_dome_y", "zed_dome_x", "zed_dome_barrel", "zed_nose_gun", "zed_leg", "zed_chunk_bone"].map(String::from).to_vec();
        let tracks: Vec<String> = bones.iter().map(|b| format!("\"{}\"", zero_hash::crc_hex(b))).collect();
        let meta = crate::json::parse(&format!(
            r#"{{"fps":30,"banks":{{"zed_walker":{{"clips":[{{"crc":"{}","frames":1,"offset":0,"flags":0,"tracks":[{}]}}]}}}}}}"#,
            zero_hash::crc_hex("idle"),
            tracks.join(",")
        ))
        .unwrap();
        let bank = Bank { meta, floats: Rc::from(vec![0.5f32; bones.len() * 7]) };
        let mut floats = Vec::new();
        let (clips, record) = hull_animation(&WALKER_ACTIONS, "zed_walker", &bank, &bones, &aimed, &mut floats).expect("the walker's bank");
        // The root, the leg and a chunk's bone keep their keys; the turret, its aimer, its barrel and
        // the nose gun are left to the aim.
        let kept = [0.0, -1.0, -1.0, -1.0, -1.0, 5.0, 6.0];
        assert_eq!(clips.get("idle").unwrap().tracks, kept);
        let written: Vec<f64> = record.get("clips").and_then(|c| c.get("idle")).and_then(|c| c.get("tracks")).and_then(Value::as_array).unwrap().iter().filter_map(Value::as_f64).collect();
        assert_eq!(written, kept);
        assert_eq!(floats.len(), bones.len() * 7);
    }

    #[test]
    fn springs_get_their_pitch_and_roll_factors_from_where_they_sit_and_the_body_keys_change_the_last() {
        let hash = fnv("AddSpringBody");
        let length = fnv("BodySpringLength");
        let props = pairs(&[
            (&hash, "0.0 0.7 1.5 1.4"),
            (&hash, "-0.5 0.7 -1.0 1.4"),
            (&length, "0.9"),
            ("BodyOmegaXSpringFactor", "-2.0"),
            (&hash, "0.5 0.7 0.0 2.0"),
        ]);
        let list = springs(&props);
        assert_eq!(list.len(), 3);
        let factors = |i: usize| -> Vec<f64> { list[i].get("factors").unwrap().as_array().unwrap().iter().filter_map(Value::as_f64).collect() };
        assert_eq!(factors(0), [1.0, 1.0, -1.0, 1.0, 0.0, 1.0]);
        assert_eq!(factors(1), [1.0, 1.0, -2.0, 1.0, -1.0, 1.0]);
        assert_eq!(list[1].get("length").and_then(Value::as_f64), Some(0.9));
        assert_eq!(list[0].get("length").and_then(Value::as_f64), Some(0.7));
        let mut last = factors(2);
        last.truncate(3);
        assert_eq!(last, [1.0, 1.0, 0.0]);
    }

    #[test]
    fn seat_value_assigns_per_seat_channels_instead_of_unit_flat_channels() {
        let props = pairs(&[
            ("WALKERSECTION", "BODY"),
            ("WeaponSection", "1"),
            ("WeaponName", "rep_weap_walk_atte_laser"),
            ("WeaponSection", "2"),
            ("WeaponName", "rep_weap_walk_atte_recoilless"),
            ("WALKERSECTION", "TURRET1"),
            ("WeaponSection", "1"),
            ("WeaponName", "rep_weap_walk_atte_turret_cannon"),
            ("WALKERSECTION", "TURRET2"),
            ("WeaponName", "rep_weap_walk_atte_rear_gun"),
        ]);
        let atte_seats = seats(&props);
        assert_eq!(atte_seats.len(), 3);
        let unit = crate::json::parse(
            r#"{
                "weapons": [
                    {"class": "rep_weap_walk_atte_laser", "channel": 0},
                    {"class": "rep_weap_walk_atte_recoilless", "channel": 1},
                    {"class": "rep_weap_walk_atte_turret_cannon", "channel": 2},
                    {"class": "rep_weap_walk_atte_rear_gun", "channel": 2}
                ]
            }"#,
        )
        .unwrap();
        let channels: Vec<Vec<Option<f64>>> = atte_seats
            .iter()
            .map(|seat| {
                seat_value(seat, &unit)
                    .get("weapons")
                    .and_then(Value::as_array)
                    .unwrap()
                    .iter()
                    .map(|w| w.get("def").and_then(|d| d.get("channel")).and_then(Value::as_f64))
                    .collect()
            })
            .collect();
        assert_eq!(
            channels,
            vec![vec![Some(0.0), Some(1.0)], vec![Some(0.0)], vec![Some(0.0)]]
        );
        // Two-seat vehicles (AAT, fighter tanks, AT-ST, combat speeder) also put channel 1 on seat 1's
        // sole primary weapon in units.json; seat_value resets it to 0 for that seat.
        let two_seat_props = pairs(&[
            ("ControlSection", "BODY"),
            ("WeaponSection", "1"),
            ("WeaponName", "tank_main"),
            ("WeaponSection", "2"),
            ("WeaponName", "tank_secondary"),
            ("ControlSection", "TURRET"),
            ("WeaponSection", "1"),
            ("WeaponName", "tank_turret"),
        ]);
        let two_seats = seats(&two_seat_props);
        let two_unit = crate::json::parse(
            r#"{
                "weapons": [
                    {"class": "tank_main", "channel": 0},
                    {"class": "tank_secondary", "channel": 1},
                    {"class": "tank_turret", "channel": 1}
                ]
            }"#,
        )
        .unwrap();
        let two_channels: Vec<Vec<Option<f64>>> = two_seats
            .iter()
            .map(|seat| {
                seat_value(seat, &two_unit)
                    .get("weapons")
                    .and_then(Value::as_array)
                    .unwrap()
                    .iter()
                    .map(|w| w.get("def").and_then(|d| d.get("channel")).and_then(Value::as_f64))
                    .collect()
            })
            .collect();
        assert_eq!(two_channels, vec![vec![Some(0.0), Some(1.0)], vec![Some(0.0)]]);
    }
}
