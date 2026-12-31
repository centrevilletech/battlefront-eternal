//! The content definitions the rounds and items read: an ordnance class
//! (a bolt's, a rocket's, a grenade's), an explosion, an item class. Each
//! field is held as the JavaScript value the definition holds there
//! ([`Field`]), and read with JavaScript's own rules (`??`, `||`, `typeof`,
//! ToNumber), so a field the content leaves out or gives an odd type reads
//! here as it reads and src/items.js.

use crate::store::DefId;

pub use bfe_content::js::string_to_number;

/// A definition's field it.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Field {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    /// An explosion's definition: its index in the battle's explosions.
    Explosion(DefId),
    /// Any other object (an array, a record).
    Object,
}

impl Field {
    /// null or undefined (what `??` tests).
    pub fn is_nullish(&self) -> bool {
        matches!(self, Field::Undefined | Field::Null)
    }

    /// JavaScript's truthiness (what `if` and `||` test).
    pub fn truthy(&self) -> bool {
        match self {
            Field::Undefined | Field::Null => false,
            Field::Bool(b) => *b,
            Field::Num(x) => !(*x == 0.0 || x.is_nan()),
            Field::Str(s) => !s.is_empty(),
            Field::Explosion(_) | Field::Object => true,
        }
    }

    /// `typeof x === "object"` (null included).
    pub fn is_object(&self) -> bool {
        matches!(self, Field::Null | Field::Explosion(_) | Field::Object)
    }

    /// ToNumber, as arithmetic and comparisons with a number apply it.
    pub fn num(&self) -> f64 {
        match self {
            Field::Undefined => f64::NAN,
            Field::Null => 0.0,
            Field::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            Field::Num(x) => *x,
            Field::Str(s) => string_to_number(s),
            // A plain object's text is "[object Object]".
            Field::Explosion(_) | Field::Object => f64::NAN,
        }
    }

    /// `x ?? fallback`, as a number.
    pub fn or_nullish(&self, fallback: f64) -> f64 {
        if self.is_nullish() {
            fallback
        } else {
            self.num()
        }
    }

    /// `x || fallback`, as a number.
    pub fn or(&self, fallback: f64) -> f64 {
        if self.truthy() {
            self.num()
        } else {
            fallback
        }
    }

    /// `x > 0`.
    pub fn positive(&self) -> bool {
        self.num() > 0.0
    }

    /// `x === name` for a string.
    pub fn is(&self, name: &str) -> bool {
        matches!(self, Field::Str(s) if s == name)
    }
}

/// An ordnance class (weapons.json's `ordnance`): what fire() makes of it
/// and how it flies.
#[derive(Clone, Debug, PartialEq)]
pub struct OrdnanceDef {
    pub base: Field,
    pub velocity: Field,
    pub life_span: Field,
    pub gravity: Field,
    pub laser_length: Field,
    pub glow_length: Field,
    pub blur_length: Field,
    pub damage: Field,
    pub scale_time: Field,
    pub turn_rate: Field,
    pub waver_turn: Field,
    pub waver_rate: Field,
    pub stick_terrain: Field,
    pub stick_building: Field,
    pub explosion_impact: Field,
    pub explosion_expire: Field,
    /// The 2005 sticky class's other holds: a vehicle, a destroyed building,
    /// an unbuilt one (the 2004 game reads none of them).
    pub stick_vehicle: Field,
    pub stick_building_dead: Field,
    pub stick_building_unbuilt: Field,
}

impl OrdnanceDef {
    pub const FIELDS: [&'static str; 19] = [
        "base",
        "Velocity",
        "LifeSpan",
        "Gravity",
        "LaserLength",
        "GlowLength",
        "BlurLength",
        "Damage",
        "ScaleTime",
        "TurnRate",
        "WaverTurn",
        "WaverRate",
        "StickTerrain",
        "StickBuilding",
        "ExplosionImpact",
        "ExplosionExpire",
        "StickVehicle",
        "StickBuildingDead",
        "StickBuildingUnbuilt",
    ];

    /// From its fields by name.
    pub fn read(mut get: impl FnMut(&str) -> Field) -> OrdnanceDef {
        OrdnanceDef {
            base: get("base"),
            velocity: get("Velocity"),
            life_span: get("LifeSpan"),
            gravity: get("Gravity"),
            laser_length: get("LaserLength"),
            glow_length: get("GlowLength"),
            blur_length: get("BlurLength"),
            damage: get("Damage"),
            scale_time: get("ScaleTime"),
            turn_rate: get("TurnRate"),
            waver_turn: get("WaverTurn"),
            waver_rate: get("WaverRate"),
            stick_terrain: get("StickTerrain"),
            stick_building: get("StickBuilding"),
            explosion_impact: get("ExplosionImpact"),
            explosion_expire: get("ExplosionExpire"),
            stick_vehicle: get("StickVehicle"),
            stick_building_dead: get("StickBuildingDead"),
            stick_building_unbuilt: get("StickBuildingUnbuilt"),
        }
    }

    /// glowLength: reading LaserLength sets GlowLength to three
    /// times it, and a GlowLength named after replaces that.
    pub fn glow(&self) -> f64 {
        if !self.glow_length.is_nullish() {
            self.glow_length.num()
        } else if self.laser_length.truthy() {
            self.laser_length.num() * 3.0
        } else {
            0.0
        }
    }
}

/// An explosion (an ordnance's ExplosionImpact or ExplosionExpire, an
/// item's ExplosionDeath and the rest): what its blast does to an item.
#[derive(Clone, Debug, PartialEq)]
pub struct ExplosionDef {
    pub damage: Field,
    pub damage_radius_inner: Field,
    pub damage_radius_outer: Field,
    /// PersonScale, AnimalScale, DroidScale, VehicleScale, BuildingScale.
    pub scales: [Field; 5],
}

/// HEALTH_SCALES's keys, in the order of `ExplosionDef::scales`.
pub const HEALTH_TYPES: [&str; 5] = ["person", "animal", "droid", "vehicle", "building"];
pub const SCALE_FIELDS: [&str; 5] = ["PersonScale", "AnimalScale", "DroidScale", "VehicleScale", "BuildingScale"];

impl ExplosionDef {
    pub fn read(mut get: impl FnMut(&str) -> Field) -> ExplosionDef {
        ExplosionDef {
            damage: get("Damage"),
            damage_radius_inner: get("DamageRadiusInner"),
            damage_radius_outer: get("DamageRadiusOuter"),
            scales: SCALE_FIELDS.map(&mut get),
        }
    }

    /// healthScale(def, healthType): the scale its health type
    /// names (`String(healthType).toLowerCase()`; person when it names
    /// none), 1 when the explosion gives none.
    pub fn health_scale(&self, health_type: &Field) -> f64 {
        let text = match health_type {
            Field::Undefined => "undefined".to_string(),
            Field::Null => "null".to_string(),
            Field::Str(s) => s.to_lowercase(),
            // Numbers and booleans name no health type.
            _ => String::new(),
        };
        let at = HEALTH_TYPES.iter().position(|t| *t == text).unwrap_or(0);
        self.scales[at].or_nullish(1.0)
    }

    /// blastDamage: Damage, by the falloff over the distance
    /// and the scale for the health type.
    pub fn damage_at(&self, distance: f64, health_type: &Field) -> f64 {
        self.damage.or(0.0) * self.share(distance) * self.health_scale(health_type)
    }

    /// blastShare.
    pub fn share(&self, distance: f64) -> f64 {
        falloff(distance, self.damage_radius_inner.or(0.0), self.damage_radius_outer.or(0.0))
    }
}

/// falloff: full inside the inner radius, down to nothing at the
/// outer.
pub fn falloff(distance: f64, inner: f64, outer: f64) -> f64 {
    if distance < inner {
        return 1.0;
    }
    if distance < outer && outer > inner {
        return (outer - distance) / (outer - inner);
    }
    0.0
}

/// An item class (a side's `items`: a mine, a power-up).
#[derive(Clone, Debug, PartialEq)]
pub struct ItemDef {
    pub base: Field,
    pub gravity: Field,
    pub rebound: Field,
    pub friction: Field,
    pub life_span: Field,
    pub max_health: Field,
    pub health_type: Field,
    pub explosion_death: Field,
    pub explosion_trigger: Field,
    pub explosion_expire: Field,
    pub trigger_radius: Field,
    pub suppress_radius: Field,
    /// Whether an enemy touching the mine sets it off at once, still closing or not.
    pub trigger_contact: Field,
    /// A 2005 power-up's other gifts, by [`GIFT_FIELDS`]: energy, and the offense and defense buffs.
    pub gifts: [Field; 5],
}

/// A 2005 power-up's gifts besides health and ammunition: its energy, its offense buff's seconds and damage
/// multiplier, its defense buff's seconds and damage-taken multiplier.
pub const GIFT_FIELDS: [&str; 5] = ["SoldierEnergy", "BuffOffenseTimer", "BuffOffenseMult", "BuffDefenseTimer", "BuffDefenseMult"];

impl ItemDef {
    pub fn read(mut get: impl FnMut(&str) -> Field) -> ItemDef {
        ItemDef {
            base: get("base"),
            gravity: get("Gravity"),
            rebound: get("Rebound"),
            friction: get("Friction"),
            life_span: get("LifeSpan"),
            max_health: get("MaxHealth"),
            health_type: get("HealthType"),
            explosion_death: get("ExplosionDeath"),
            explosion_trigger: get("ExplosionTrigger"),
            explosion_expire: get("ExplosionExpire"),
            trigger_radius: get("TriggerRadius"),
            suppress_radius: get("SuppressRadius"),
            trigger_contact: get("TriggerContact"),
            gifts: GIFT_FIELDS.map(&mut get),
        }
    }
}

/// Additional ordnance tuning fields used by Battlefront II (2005) projectiles.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Swbf2OrdnanceTuning {
    pub damage_final: Option<f64>,
    pub damage_transition_delay: f64,
    pub damage_transition_period: f64,
    pub range: Option<f64>,
    pub pass_through: bool,
    pub min_speed: Option<f64>,
    pub acceleration: f64,
}

impl Swbf2OrdnanceTuning {
    /// Linearly transitions direct-hit damage from `base_damage` to
    /// `damage_final` once flight `age` exceeds `damage_transition_delay`.
    pub fn scaled_damage(&self, base_damage: f64, age: f64) -> Option<f64> {
        let final_damage = self.damage_final.filter(|v| v.is_finite() && *v >= 0.0)?;
        if !age.is_finite() || age <= self.damage_transition_delay {
            return None;
        }
        let t = if self.damage_transition_period > 0.0 {
            ((age - self.damage_transition_delay) / self.damage_transition_period).clamp(0.0, 1.0)
        } else {
            1.0
        };
        Some(base_damage + (final_damage - base_damage) * t)
    }
}

/// The battle's definitions the rounds and items read, by index, and its
/// item pools (`pools`: how many items of each base the world
/// holds at most, power-ups 25 and mines 50 unless the mission says).
#[derive(Clone, Debug, Default)]
pub struct Defs {
    pub ordnance: Vec<OrdnanceDef>,
    pub explosion: Vec<ExplosionDef>,
    pub item: Vec<ItemDef>,
    pub pools: Vec<(String, Field)>,
    pub swbf2_tuning: Vec<Swbf2OrdnanceTuning>,
    /// By item class: a 2005 auto turret's gun (none for every other item).
    pub turrets: Vec<Option<TurretDef>>,
}

impl Defs {
    /// The item class's turret, when it is a 2005 auto turret.
    pub fn turret(&self, item: DefId) -> Option<&TurretDef> {
        self.turrets.get(item.0 as usize).and_then(Option::as_ref)
    }
    pub fn ordnance(&self, id: DefId) -> &OrdnanceDef {
        &self.ordnance[id.0 as usize]
    }
    pub fn explosion(&self, id: DefId) -> &ExplosionDef {
        &self.explosion[id.0 as usize]
    }
    pub fn item(&self, id: DefId) -> &ItemDef {
        &self.item[id.0 as usize]
    }
    pub fn swbf2_tuning(&self, id: DefId) -> Option<&Swbf2OrdnanceTuning> {
        self.swbf2_tuning.get(id.0 as usize)
    }

    /// `pools[base] ?? Infinity`.
    pub fn pool(&self, base: &Field) -> f64 {
        match base {
            // 2005 auto turrets have the one fixed pool the capture is sized for.
            Field::Str(name) if name == "portableturret" => crate::items::TURRET_POOL,
            Field::Str(name) => self.pools.iter().find(|(k, _)| k == name).map_or(f64::INFINITY, |(_, v)| v.or_nullish(f64::INFINITY)),
            _ => f64::INFINITY,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_read_as_javascript_reads_them() {
        assert_eq!(Field::Undefined.or_nullish(1.0), 1.0);
        assert_eq!(Field::Num(0.0).or_nullish(1.0), 0.0);
        assert_eq!(Field::Num(0.0).or(1.0), 1.0);
        assert_eq!(Field::Str("2.5".into()).or(1.0), 2.5);
        assert!(Field::Null.is_object() && !Field::Undefined.is_object());
        assert!(!Field::Undefined.positive() && Field::Num(0.5).positive());
        let e = ExplosionDef::read(|n| match n {
            "Damage" => Field::Num(100.0),
            "DamageRadiusInner" => Field::Num(2.0),
            "DamageRadiusOuter" => Field::Num(6.0),
            "DroidScale" => Field::Num(0.5),
            _ => Field::Undefined,
        });
        assert_eq!(e.damage_at(4.0, &Field::Str("Droid".into())), 100.0 * 0.5 * 0.5);
        assert_eq!(e.damage_at(1.0, &Field::Undefined), 100.0);
        assert_eq!(e.damage_at(7.0, &Field::Undefined), 0.0);
    }

    #[test]
    fn swbf2_flight_age_damage_transitions_up_and_down() {
        let falloff = Swbf2OrdnanceTuning {
            damage_final: Some(40.0),
            damage_transition_delay: 0.3,
            damage_transition_period: 0.2,
            ..Default::default()
        };
        assert_eq!(falloff.scaled_damage(120.0, 0.0), None);
        assert_eq!(falloff.scaled_damage(120.0, 0.3), None);
        assert!((falloff.scaled_damage(120.0, 0.4).unwrap() - 80.0).abs() < 1e-9);
        assert_eq!(falloff.scaled_damage(120.0, 0.5), Some(40.0));
        assert_eq!(falloff.scaled_damage(120.0, 1.2), Some(40.0));

        let ramp = Swbf2OrdnanceTuning {
            damage_final: Some(180.0),
            damage_transition_delay: 0.0,
            damage_transition_period: 0.4,
            ..Default::default()
        };
        assert_eq!(ramp.scaled_damage(60.0, 0.0), None);
        assert!((ramp.scaled_damage(60.0, 0.2).unwrap() - 120.0).abs() < 1e-9);
        assert_eq!(ramp.scaled_damage(60.0, 0.6), Some(180.0));

        let step = Swbf2OrdnanceTuning {
            damage_final: Some(25.0),
            damage_transition_delay: 0.25,
            damage_transition_period: 0.0,
            ..Default::default()
        };
        assert_eq!(step.scaled_damage(90.0, 0.25), None);
        assert_eq!(step.scaled_damage(90.0, 0.26), Some(25.0));

        assert_eq!(Swbf2OrdnanceTuning::default().scaled_damage(90.0, 1.0), None);
    }

    #[test]
    fn negative_damage_final_disables_damage_transition() {
        let sentinel = Swbf2OrdnanceTuning {
            damage_final: Some(-1.0),
            damage_transition_delay: 0.0,
            damage_transition_period: 0.25,
            ..Default::default()
        };
        assert_eq!(sentinel.scaled_damage(45.0, 0.0), None);
        assert_eq!(sentinel.scaled_damage(45.0, 0.2), None);
        assert_eq!(sentinel.scaled_damage(45.0, 2.0), None);
        // Zero final damage is valid and ramps damage down to 0.
        let to_zero = Swbf2OrdnanceTuning {
            damage_final: Some(0.0),
            damage_transition_delay: 0.1,
            damage_transition_period: 0.4,
            ..Default::default()
        };
        assert!((to_zero.scaled_damage(80.0, 0.3).unwrap() - 40.0).abs() < 1e-9);
        assert_eq!(to_zero.scaled_damage(80.0, 0.5), Some(0.0));
    }
}

/// A 2005 auto turret's gun and head (`portableturret`: its WeaponName's
/// cannon and ordnance, its turret section's limits), read once when its
/// item class is admitted. Angles in radians, times in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct TurretDef {
    /// The gun's ordnance (OrdnanceName).
    pub ordnance: DefId,
    /// MinRange and MaxRange of the gun: what it looks for a target within.
    pub min_range: f64,
    pub max_range: f64,
    /// ShotDelay: from one salvo's start to the next.
    pub shot_delay: f64,
    /// SalvoCount rounds a salvo, SalvoDelay apart.
    pub salvo_count: f64,
    pub salvo_delay: f64,
    /// The head's turn and pitch rates (PCMaxTurnSpeed, PCMaxPitchSpeed).
    pub turn_speed: f64,
    pub pitch_speed: f64,
    /// PitchLimits.
    pub pitch_min: f64,
    pub pitch_max: f64,
    /// MinSpread, MaxSpread: the gun's stray, in degrees.
    pub spread_min: f64,
    pub spread_max: f64,
    /// Where the rounds leave, above the turret's feet.
    pub muzzle_height: f64,
    /// TargetPerson, TargetDroid, TargetVehicle, TargetBuilding.
    pub person: bool,
    pub droid: bool,
    pub vehicle: bool,
    pub building: bool,
}

impl TurretDef {
    /// The words of an `items_turret` row, in order.
    pub const WORDS: usize = 17;

    pub fn from_row(row: &[f64]) -> TurretDef {
        TurretDef {
            ordnance: DefId(row[0] as u32),
            min_range: row[1],
            max_range: row[2],
            shot_delay: row[3],
            salvo_count: row[4],
            salvo_delay: row[5],
            turn_speed: row[6],
            pitch_speed: row[7],
            pitch_min: row[8],
            pitch_max: row[9],
            spread_min: row[10],
            spread_max: row[11],
            muzzle_height: row[12],
            person: row[13] != 0.0,
            droid: row[14] != 0.0,
            vehicle: row[15] != 0.0,
            building: row[16] != 0.0,
        }
    }
}
