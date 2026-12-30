//! The content combat reads: a weapon's class at each of its levels (the
//! class, then each charge level laid over it as `{ ...def, ...level }`,
//! src/weapons.js:122), the round it fires (an ordnance class) and a unit's
//! class. Fields are held as the JavaScript values the definitions hold
//! ([`Js`]) and read with JavaScript's own rules (`x || d`, `x ?? d`,
//! comparisons through ToNumber), so a field the content leaves out reads
//! here as it reads and src/combat.js.

use crate::store::DefId;
use std::rc::Rc;

/// A JavaScript value as a definition holds it.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Js {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    Arr(Rc<Vec<Js>>),
    Obj(Rc<JsObj>),
}

/// A plain object's own properties, in JavaScript's order; `def` names a
/// content definition's place in its table (a weapon's ordnance class).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JsObj {
    pub fields: Vec<(Rc<str>, Js)>,
    pub def: Option<(DefTable, DefId)>,
}

/// Which table a definition is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefTable {
    Weapon,
    Ordnance,
    Item,
    UnitClass,
    Other,
}

const UNDEFINED: Js = Js::Undefined;

impl JsObj {
    pub fn get(&self, key: &str) -> &Js {
        self.fields
            .iter()
            .find(|(k, _)| &**k == key)
            .map(|(_, v)| v)
            .unwrap_or(&UNDEFINED)
    }

    /// `{ ...self, ...over }`: self's properties in order, each that `over`
    /// also has taking its value in place, then `over`'s others in order.
    pub fn spread(&self, over: &JsObj) -> JsObj {
        let mut fields = self.fields.clone();
        for (k, v) in &over.fields {
            match fields.iter_mut().find(|(key, _)| key == k) {
                Some(slot) => slot.1 = v.clone(),
                None => fields.push((k.clone(), v.clone())),
            }
        }
        JsObj { fields, def: None }
    }
}

impl Js {
    /// A property (undefined on anything but an object).
    pub fn get(&self, key: &str) -> &Js {
        match self {
            Js::Obj(o) => o.get(key),
            _ => &UNDEFINED,
        }
    }

    /// An array's item (undefined past its end or on anything else).
    pub fn at(&self, i: usize) -> &Js {
        match self {
            Js::Arr(a) => a.get(i).unwrap_or(&UNDEFINED),
            _ => &UNDEFINED,
        }
    }

    /// An array's length (undefined's is read nowhere: 0).
    pub fn len(&self) -> usize {
        match self {
            Js::Arr(a) => a.len(),
            _ => 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn is_nullish(&self) -> bool {
        matches!(self, Js::Undefined | Js::Null)
    }

    pub fn is_undefined(&self) -> bool {
        matches!(self, Js::Undefined)
    }

    pub fn truthy(&self) -> bool {
        match self {
            Js::Undefined | Js::Null => false,
            Js::Bool(b) => *b,
            Js::Num(x) => !(*x == 0.0 || x.is_nan()),
            Js::Str(s) => !s.is_empty(),
            Js::Arr(_) | Js::Obj(_) => true,
        }
    }

    /// ToNumber.
    pub fn num(&self) -> f64 {
        match self {
            Js::Undefined => f64::NAN,
            Js::Null => 0.0,
            Js::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            Js::Num(x) => *x,
            Js::Str(s) => bfe_content::js::string_to_number(s),
            // ToPrimitive of an array is its join: "" is 0, one item is
            // that item as text; an object is NaN.
            Js::Arr(a) => match a.len() {
                0 => 0.0,
                1 => match &a[0] {
                    Js::Undefined | Js::Null => 0.0,
                    Js::Num(x) => *x,
                    Js::Str(s) => bfe_content::js::string_to_number(s),
                    _ => f64::NAN,
                },
                _ => f64::NAN,
            },
            Js::Obj(_) => f64::NAN,
        }
    }

    /// `x || d` where a number is wanted.
    pub fn or(&self, d: f64) -> f64 {
        if self.truthy() {
            self.num()
        } else {
            d
        }
    }

    /// `x ?? d` where a number is wanted.
    pub fn nn(&self, d: f64) -> f64 {
        if self.is_nullish() {
            d
        } else {
            self.num()
        }
    }

    /// A medal index in `0..limit` from a finite integer number or a non-empty numeric string;
    /// `null`, empty/whitespace strings, booleans, and non-integers mean no medal.
    pub fn medal_index(&self, limit: usize) -> Option<usize> {
        let n = match self {
            Js::Num(x) => *x,
            Js::Str(s) => {
                let s = s.trim();
                if s.is_empty() {
                    return None;
                }
                bfe_content::js::string_to_number(s)
            }
            _ => return None,
        };
        (n.is_finite() && (0.0..limit as f64).contains(&n) && n.fract() == 0.0).then_some(n as usize)
    }

    pub fn str(&self) -> Option<&str> {
        match self {
            Js::Str(s) => Some(s),
            _ => None,
        }
    }

    /// `a === "text"`.
    pub fn is_str(&self, s: &str) -> bool {
        matches!(self, Js::Str(x) if &**x == s)
    }

    pub fn obj(&self) -> Option<&Rc<JsObj>> {
        match self {
            Js::Obj(o) => Some(o),
            _ => None,
        }
    }
}

/// The weapon class fields combat reads, by name: each level keeps them in
/// this order ([`Level::get`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum K {
    Class,
    Base,
    Channel,
    AnimationBank,
    RoundsPerClip,
    Ammo,
    SpreadThreshold,
    MaxPressedTime,
    LockTime,
    ReloadTime,
    StandStillSpread,
    CrouchStillSpread,
    ProneStillSpread,
    StandAimSpread,
    CrouchAimSpread,
    ProneAimSpread,
    StandMoveSpread,
    CrouchMoveSpread,
    ProneMoveSpread,
    YawSpread,
    PitchSpread,
    HeatRecoverRate,
    HeatThreshold,
    SpreadRecoverRate,
    ShotDelay,
    TriggerSingle,
    SalvoCount,
    InitialSalvoDelay,
    SalvoDelay,
    ClearLockOnFire,
    Ordnance,
    HideOnFire,
    ShotsPerSalvo,
    ShotPatternPitchYaw,
    ShotPatternCount,
    HeatPerShot,
    SpreadPerShot,
    SpreadLimit,
    At,
    Item,
    Droid,
    Velocity,
    MaxStrength,
    MinStrength,
    KickStrength,
    KickBuildup,
    ShotElevate,
    ZoomMin,
    ZoomRate,
    ZoomMax,
    MaxItems,
    AllowDestruct,
    Swings,
    Strike,
    LockOnRange,
    ZoomFirstPerson,
    TriggerAll,
    WarmUpTime,
    CoolDownTime,
}

const KEYS: [&str; 59] = [
    "class",
    "base",
    "channel",
    "AnimationBank",
    "RoundsPerClip",
    "ammo",
    "SpreadThreshold",
    "MaxPressedTime",
    "LockTime",
    "ReloadTime",
    "StandStillSpread",
    "CrouchStillSpread",
    "ProneStillSpread",
    "StandAimSpread",
    "CrouchAimSpread",
    "ProneAimSpread",
    "StandMoveSpread",
    "CrouchMoveSpread",
    "ProneMoveSpread",
    "YawSpread",
    "PitchSpread",
    "HeatRecoverRate",
    "HeatThreshold",
    "SpreadRecoverRate",
    "ShotDelay",
    "TriggerSingle",
    "SalvoCount",
    "InitialSalvoDelay",
    "SalvoDelay",
    "ClearLockOnFire",
    "ordnance",
    "HideOnFire",
    "ShotsPerSalvo",
    "ShotPatternPitchYaw",
    "ShotPatternCount",
    "HeatPerShot",
    "SpreadPerShot",
    "SpreadLimit",
    "at",
    "item",
    "droid",
    "Velocity",
    "MaxStrength",
    "MinStrength",
    "KickStrength",
    "KickBuildup",
    "ShotElevate",
    "ZoomMin",
    "ZoomRate",
    "ZoomMax",
    "MaxItems",
    "AllowDestruct",
    "swings",
    "strike",
    "LockOnRange",
    "ZoomFirstPerson",
    "TriggerAll",
    "WarmUpTime",
    "CoolDownTime",
];

/// PlayerCombat.arc's immutable emitter fields. Resolve names and numeric
/// defaults during content loading, rather than a keyed lookup for every link.
#[derive(Clone, Debug, PartialEq)]
pub struct ArcDef {
    pub length: f64,
    pub sine: f64,
    pub name: Option<Rc<str>>,
    pub damage: f64,
    pub max_damage: f64,
    pub first_radius: f64,
    pub max_targets: f64,
    pub threshold: f64,
    pub jump: f64,
    pub drop: f64,
    pub no_chaining: bool,
    pub affect_friends: bool,
    pub affect_enemies: bool,
    pub smolder_damage_rate: f64,
    pub smolder_timer: f64,
    pub smolder_effect: Option<Rc<str>>,
    pub aimer_effect: Option<Rc<str>>,
}
/// A 2005 emitter interpolates its two damage values at the shot's charge.
/// A cone without chaining shares the result across its candidates, down to
/// the uncharged damage per target. A chained strike takes the full amount.
pub(crate) fn emitter_damage(damage: f64, max_damage: f64, charge: f64, shared_targets: usize) -> f64 {
    let charged = damage + (max_damage - damage) * charge;
    if shared_targets == 0 { charged } else { v8math::max(charged / shared_targets as f64, damage) }
}

impl ArcDef {
    fn read(def: &Js, faults: &mut u32) -> Self {
        let flag = |key: &str, default: bool| {
            let v = def.get(key);
            if v.is_nullish() {
                default
            } else {
                let n = v.num();
                n != 0.0 && !n.is_nan()
            }
        };
        let opt_str = |key: &str| match def.get(key) {
            Js::Str(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        let first_radius = {
            let v = def.get("FirstRadius");
            if v.is_nullish() {
                f64::NAN
            } else {
                let n = v.num();
                if n.is_finite() {
                    n
                } else {
                    *faults = faults.saturating_add(1);
                    f64::NAN
                }
            }
        };
        let mut finite_nn = |key: &str, default: f64| -> f64 {
            let v = def.get(key);
            if v.is_nullish() {
                return default;
            }
            let n = v.num();
            if n.is_finite() {
                n
            } else {
                *faults = faults.saturating_add(1);
                default
            }
        };
        let angle = finite_nn("ConeAngle", 60.0);
        Self {
            length: finite_nn("ConeLength", 10.0),
            sine: v8math::sin(((angle / 2.0) * std::f64::consts::PI) / 180.0),
            name: match def.get("LightningEffect") {
                Js::Str(s) => Some(s.clone()),
                _ => None,
            },
            damage: finite_nn("Damage", 0.0),
            max_damage: finite_nn("MaxDamage", 0.0),
            first_radius,
            max_targets: finite_nn("MaxTargets", 5.0),
            threshold: finite_nn("DamageThreshold", 0.0),
            jump: finite_nn("MaxJumpDistance", 10.0),
            drop: finite_nn("DamageDropPerTarget", 0.0),
            no_chaining: flag("NoChaining", false),
            affect_friends: flag("AffectFriends", true),
            affect_enemies: flag("AffectEnemies", true),
            smolder_damage_rate: jsrt::js_max(finite_nn("SmolderDamageRate", 0.0), 0.0),
            smolder_timer: jsrt::js_max(finite_nn("SmolderEffectTimer", 0.0), 0.0),
            smolder_effect: opt_str("SmolderEffect"),
            aimer_effect: opt_str("PlayEffectOnOwnerAimer"),
        }
    }
}

/// One prepared swing's length and hit time (meleeSwings).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Swing {
    pub duration: f64,
    pub hit: f64,
}

/// meleeSwings takes at most three authored swings. Convert the
/// two numeric fields once: updating a held blade never rebuilds a class table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeleeSwings {
    entries: [Swing; 3],
    count: usize,
}
impl MeleeSwings {
    fn read(def: &Js, faults: &mut u32) -> Self {
        let mut result = Self {
            entries: [Swing { duration: 1.0, hit: 0.5 }; 3],
            count: def.len().min(3).max(1),
        };
        for i in 0..def.len().min(3) {
            let raw_dur = def.at(i).get("duration");
            let dur = if raw_dur.is_nullish() {
                1.0
            } else {
                let n = raw_dur.num();
                if n.is_finite() && n > 0.0 && n <= 60.0 {
                    n
                } else {
                    *faults = faults.saturating_add(1);
                    1.0
                }
            };
            let raw_hit = def.at(i).get("hit");
            let hit = if raw_hit.is_nullish() {
                0.5
            } else {
                let n = raw_hit.num();
                if (0.0..=60.0).contains(&n) {
                    n
                } else {
                    *faults = faults.saturating_add(1);
                    0.5
                }
            };
            result.entries[i] = Swing { duration: dur, hit };
        }
        result
    }
    pub fn entries(&self) -> &[Swing] {
        &self.entries[..self.count]
    }
}

/// A weapon class at one level: its object and prepared fields combat reads.
#[derive(Clone, Debug, PartialEq)]
pub enum WeaponBase { Other, Shield, Launcher, Grenade, Dispenser, Detonator, Remote, Melee, Repair }
impl WeaponBase {
    fn read(value:&Js) -> Self {
        match value.str() {
            Some("shield")=>Self::Shield,Some("launcher")=>Self::Launcher,
            Some("grenade")=>Self::Grenade,Some("dispenser")=>Self::Dispenser,
            Some("remote")=>Self::Remote,Some("melee")=>Self::Melee,
            Some("repair")=>Self::Repair,_=>Self::Other,
        }
    }
    fn read_for_family(family: bfe_family::GameFamily, value: &Js) -> Self {
        if family == bfe_family::GameFamily::Swbf2 && value.str() == Some("detonator") {
            Self::Detonator
        } else {
            Self::read(value)
        }
    }
    pub fn thrown(&self) -> bool {matches!(self,Self::Grenade|Self::Dispenser|Self::Detonator|Self::Remote)}
}

#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    pub obj: Rc<JsObj>,
    pub kind: WeaponBase,
    pub missile: bool,
    pub emitter: bool,
    pub arc: ArcDef,
    pub bank: Rc<str>,
    pub swings: MeleeSwings,
    pub can_deflect: bool,
    // LiveObjects locks use authored flags, including undefined's distinction
    // from numeric zero. Prepare them here rather than reading keys per unit.
    pub repair: crate::battle::live::Definition,
    vals: Vec<Js>,
    pub cosmetic_round: bool,
    // Resolve item refill exclusions once, outside the pickup loop.
    pub accepts_ammo_pickups: bool,
    /// A dispenser whose item is a deployable turret (the 2005 auto turret):
    /// the battle has no such item, so its throw places nothing.
    pub turret_dispenser: bool,
    /// Authored FireAnim slot selector (0 = primary/underhand, 1 = secondary/overhand).
    pub fire_anim: u8,
    /// A shield weapon's bubble, which rounds meet while the shield is up.
    pub bubble: Option<Bubble>,
    /// Count of explicitly invalid numeric fields sanitized at load (0 for sound data).
    pub data_faults: u32,
}

/// A droideka's shield as a body rounds can meet: an ellipsoid whose three
/// radii are the shield class's `ShieldRadius` (one number fills all three),
/// about `ShieldOffset` in the body's frame (x to its left, y up, z ahead).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bubble {
    pub radii: [f64; 3],
    pub offset: [f64; 3],
}

impl Bubble {
    pub fn center(&self, position: [f64; 3], yaw: f64) -> three::Vector3 {
        let (sin, cos) = v8math::sin_cos(yaw);
        let [x, y, z] = self.offset;
        three::Vector3::new(position[0] + cos * x + sin * z, position[1] + y, position[2] - sin * x + cos * z)
    }

    /// From a shield class; None without a positive radius on every axis.
    pub fn read(obj: &JsObj) -> Option<Bubble> {
        let radius = numbers(obj.get("ShieldRadius"));
        let first = *radius.first()?;
        let radii = [first, radius.get(1).copied().unwrap_or(first), radius.get(2).copied().unwrap_or(first)];
        if !radii.iter().all(|r| *r > 0.0 && r.is_finite()) {
            return None;
        }
        // A missing offset component is zero, as the class reads it.
        let offset = numbers(obj.get("ShieldOffset"));
        let at = |i: usize| offset.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
        Some(Bubble { radii, offset: [at(0), at(1), at(2)] })
    }
}

/// A 2005 soldier's recon droid: a remote weapon without a `droid` whose
/// ordnance is a droid and no guided missile. None in a 2004 battle.
pub fn swbf2_recon_droid(family: bfe_family::GameFamily, obj: &JsObj) -> Option<Js> {
    if family != bfe_family::GameFamily::Swbf2 || !obj.get("base").is_str("remote") || obj.get("droid").truthy() {
        return None;
    }
    let ordnance = obj.get("ordnance");
    (ordnance.get("base").is_str("droid") && !ordnance.get("GuidedMissile").truthy()).then(|| ordnance.clone())
}

/// The numbers of a key given as one number, a list or a string "x y z".
fn numbers(value: &Js) -> Vec<f64> {
    match value {
        Js::Num(n) => vec![*n],
        Js::Arr(list) => list.iter().map(Js::num).collect(),
        Js::Str(text) => text.split_whitespace().map(|part| part.parse().unwrap_or(f64::NAN)).collect(),
        _ => Vec::new(),
    }
}

const MAX_WEAPON_DELAY: f64 = 3600.0;
const MAX_WEAPON_COUNT: f64 = 256.0;
/// The shortest repair tool delay (s): at most two repair steps in a 60 Hz tick.
const MIN_REPAIR_DELAY: f64 = 0.01;

/// Validate and normalize one weapon level's numeric fields at load.
/// Missing optional fields take the game's default silently (0 faults);
/// explicitly non-finite, negative (where disallowed), or out-of-range
/// values are replaced with the default and counted as data faults.
fn validate_level_vals(kind: &WeaponBase, vals: &mut [Js], faults: &mut u32) {
    let check_nonneg = |vals: &mut [Js], k: K, missing: Option<f64>, bad: f64, max: f64, positive: bool, faults: &mut u32| {
        let slot = &mut vals[k as usize];
        if slot.is_nullish() {
            if let Some(d) = missing {
                *slot = Js::Num(d);
            }
            return;
        }
        let n = slot.num();
        let ok = n.is_finite() && (if positive { n > 0.0 } else { n >= 0.0 }) && n <= max;
        if !ok {
            *slot = Js::Num(bad);
            *faults = faults.saturating_add(1);
        }
    };
    let check_finite = |vals: &mut [Js], k: K, fallback: Js, faults: &mut u32| {
        let slot = &mut vals[k as usize];
        if slot.is_nullish() {
            return;
        }
        if !slot.num().is_finite() {
            *slot = fallback;
            *faults = faults.saturating_add(1);
        }
    };

    // Delays: repair tools must have a strictly positive delay or their tick loop never ends.
    let (delay_default, delay_positive) = match kind {
        WeaponBase::Repair => (0.125, true),
        WeaponBase::Grenade | WeaponBase::Dispenser | WeaponBase::Detonator | WeaponBase::Remote => (0.125, false),
        _ => (0.0, false),
    };
    check_nonneg(vals, K::ShotDelay, Some(delay_default), delay_default, MAX_WEAPON_DELAY, delay_positive, faults);
    // A repair tool repeats its tick loop once per ShotDelay: a tiny delay would make one tick run
    // millions of times. Below the floor it is raised to the floor and counted.
    if matches!(kind, WeaponBase::Repair) && vals[K::ShotDelay as usize].num() < MIN_REPAIR_DELAY {
        vals[K::ShotDelay as usize] = Js::Num(MIN_REPAIR_DELAY);
        *faults = faults.saturating_add(1);
    }
    let initial_default = if kind.thrown() { 0.3 } else { 0.0 };
    check_nonneg(vals, K::InitialSalvoDelay, Some(initial_default), initial_default, MAX_WEAPON_DELAY, false, faults);
    check_nonneg(vals, K::ReloadTime, Some(0.6), 0.6, MAX_WEAPON_DELAY, false, faults);

    // Salvo and shot counts.
    check_nonneg(vals, K::SalvoCount, None, 1.0, MAX_WEAPON_COUNT, false, faults);
    check_nonneg(vals, K::ShotsPerSalvo, None, 1.0, MAX_WEAPON_COUNT, false, faults);
    check_nonneg(vals, K::SalvoDelay, None, 0.0, MAX_WEAPON_DELAY, false, faults);
    check_nonneg(vals, K::MaxPressedTime, None, 0.0, MAX_WEAPON_DELAY, false, faults);
    check_nonneg(vals, K::LockTime, None, 0.0, MAX_WEAPON_DELAY, false, faults);
    check_nonneg(vals, K::WarmUpTime, None, 0.0, MAX_WEAPON_DELAY, false, faults);
    check_nonneg(vals, K::CoolDownTime, None, 0.0, MAX_WEAPON_DELAY, false, faults);

    // Non-negative rates, limits, and counts.
    for (k, bad) in [
        (K::HeatPerShot, 0.0),
        (K::HeatRecoverRate, 0.0),
        (K::HeatThreshold, 1.0),
        (K::SpreadPerShot, 0.0),
        (K::SpreadRecoverRate, 0.0),
        (K::SpreadThreshold, 0.0),
        (K::MaxItems, 0.0),
        (K::Velocity, 10.0),
        (K::ZoomMin, 1.0),
        (K::ZoomMax, 1.0),
        (K::ZoomRate, 0.0),
        (K::KickBuildup, 2.0),
        (K::ShotPatternCount, 0.0),
        (K::Ammo, 0.0),
    ] {
        check_nonneg(vals, k, None, bad, f64::MAX, false, faults);
    }

    // SpreadLimit leaves nullish as unbounded (f64::INFINITY via .nn), but rejects explicit bad values.
    {
        let slot = &mut vals[K::SpreadLimit as usize];
        if !slot.is_nullish() {
            let n = slot.num();
            if !n.is_finite() || n < 0.0 {
                *slot = Js::Undefined;
                *faults = faults.saturating_add(1);
            }
        }
    }

    // RoundsPerClip allows -1 (bottomless in 2004 data), but rejects non-finite values.
    check_finite(vals, K::RoundsPerClip, Js::Num(0.0), faults);

    // Other signed or optional numeric fields: preserve nullish, reject explicit non-finite values.
    for k in [
        K::StandStillSpread,
        K::CrouchStillSpread,
        K::ProneStillSpread,
        K::StandAimSpread,
        K::CrouchAimSpread,
        K::ProneAimSpread,
        K::StandMoveSpread,
        K::CrouchMoveSpread,
        K::ProneMoveSpread,
        K::YawSpread,
        K::PitchSpread,
        K::KickStrength,
        K::ShotElevate,
        K::MinStrength,
        K::MaxStrength,
        K::At,
        K::Channel,
        K::TriggerSingle,
        K::LockOnRange,
    ] {
        check_finite(vals, k, Js::Undefined, faults);
    }

    // ShotPatternPitchYaw: every entry must hold two finite angles.
    if let Js::Arr(entries) = &vals[K::ShotPatternPitchYaw as usize] {
        let all_finite = entries
            .iter()
            .all(|entry| entry.at(0).num().is_finite() && entry.at(1).num().is_finite());
        if !all_finite {
            let clean: Vec<Js> = entries
                .iter()
                .map(|entry| {
                    let a = entry.at(0).num();
                    let b = entry.at(1).num();
                    if !a.is_finite() {
                        *faults = faults.saturating_add(1);
                    }
                    if !b.is_finite() {
                        *faults = faults.saturating_add(1);
                    }
                    Js::Arr(Rc::new(vec![
                        Js::Num(if a.is_finite() { a } else { 0.0 }),
                        Js::Num(if b.is_finite() { b } else { 0.0 }),
                    ]))
                })
                .collect();
            vals[K::ShotPatternPitchYaw as usize] = Js::Arr(Rc::new(clean));
        }
    }
}

impl Level {
    pub fn new(obj: Rc<JsObj>) -> Level {
        Self::new_for_family(bfe_family::GameFamily::Swbf1, obj)
    }

    pub fn new_for_family(family: bfe_family::GameFamily, obj: Rc<JsObj>) -> Level {
        let kind = WeaponBase::read_for_family(family, obj.get("base"));
        let bubble = if matches!(kind, WeaponBase::Shield) { Bubble::read(&obj) } else { None };
        let mut vals: Vec<Js> = KEYS.iter().map(|k| obj.get(k).clone()).collect();
        // A 2005 recon droid is its remote weapon's ordnance (a droid that is
        // no guided missile): the weapon launches it as the 2004 one's droid.
        if let Some(droid) = swbf2_recon_droid(family, &obj) {
            vals[K::Droid as usize] = droid;
            vals[K::Ordnance as usize] = Js::Undefined;
        }
        let mut data_faults = 0u32;
        validate_level_vals(&kind, &mut vals, &mut data_faults);
        let vals = vals;
        let ordnance = &vals[K::Ordnance as usize];
        // PredictedShots.fire admits these classes before choosing a barrel.
        let cosmetic_round = ordnance.truthy() && !matches!(ordnance.get("base").str(), Some("sticky" | "grenade" | "emitterordnance"));
        let powerup_dispenser = obj.get("base").is_str("dispenser") && obj.get("item").get("base").is_str("powerupitem");
        let accepts_ammo_pickups = !powerup_dispenser
            && !(family == bfe_family::GameFamily::Swbf2 && obj.get("RefillFromItem").num() == 0.);
        let turret_dispenser = obj.get("base").is_str("dispenser")
            && (obj.get("item").get("base").is_str("portableturret") || ordnance.get("base").is_str("portableturret"));
        let fire_anim_raw = obj.get("FireAnim").num();
        let fire_anim = if fire_anim_raw.is_finite() && fire_anim_raw != 0.0 { 1 } else { 0 };
        let missile = ordnance.get("base").is_str("missile");
        let emitter = ordnance.get("base").is_str("emitterordnance");
        let arc = ArcDef::read(ordnance, &mut data_faults);
        let swings = MeleeSwings::read(obj.get("swings"), &mut data_faults);
        let deflect = obj.get("CanDeflect").num();
        let repair = repair_definition(&obj);
        let value = obj.get("AnimationBank");
        let bank = if !value.truthy() {
            Rc::from("rifle")
        } else {
            match value {
                Js::Str(s) => s.clone(),
                other => Rc::from(format!("{}", other.num())),
            }
        };
        Level {
            obj,
            kind,
            vals,
            missile,
            emitter,
            arc,
            bank,
            swings,
            can_deflect: deflect != 0.0 && !deflect.is_nan(),
            repair,
            cosmetic_round,
            accepts_ammo_pickups,
            turret_dispenser,
            fire_anim,
            bubble,
            data_faults,
        }
    }

    #[inline]
    pub fn get(&self, k: K) -> &Js {
        &self.vals[k as usize]
    }

    /// Any other field, by name.
    pub fn field(&self, key: &str) -> &Js {
        self.obj.get(key)
    }
}

// LiveObjects.repairs reads four amounts and rejects only explicit zero target
// flags. This runs at content load, preserving primitives without cloning or
// searching definition strings while a repair tool acquires its next target.
fn repair_definition(obj: &JsObj) -> crate::battle::live::Definition {
    use crate::ordnance::defs::{ExplosionDef, Field};
    fn field(value: &Js) -> Field {
        match value {
            Js::Undefined => Field::Undefined,
            Js::Null => Field::Null,
            Js::Bool(b) => Field::Bool(*b),
            Js::Num(n) => Field::Num(*n),
            Js::Str(s) => Field::Str(s.to_string()),
            _ => Field::Object,
        }
    }
    crate::battle::live::Definition {
        repair: ["BuildingHealth", "VehicleHealth", "BuildingRebuild", "BuildingBuild"]
            .map(|name| field(obj.get(name))),
        target_vehicle: field(obj.get("TargetVehicle")),
        target_neutral: field(obj.get("TargetNeutral")),
        target_enemy: field(obj.get("TargetEnemy")),
        target_friendly: field(obj.get("TargetFriendly")),
        range: field(obj.get("LockOnRange")),
        angle: field(obj.get("LockOnAngle")),
        shield_scale: field(obj.get("ShieldScale")),
        explosion: ExplosionDef::read(|name| field(obj.get(name))),
    }
}

/// A weapon class: its levels (`levels`).
#[derive(Clone, Debug, PartialEq)]
pub struct WeaponClass {
    pub levels: Vec<Level>,
}

impl WeaponClass {
    /// `[def, ...(def.charges || []).map((level) => ({ ...def, ...level }))]`.
    pub fn new(def: Rc<JsObj>) -> WeaponClass {
        Self::new_for_family(bfe_family::GameFamily::Swbf1, def)
    }

    pub fn new_for_family(family: bfe_family::GameFamily, def: Rc<JsObj>) -> WeaponClass {
        let mut levels = vec![Level::new_for_family(family, def.clone())];
        let charges = def.get("charges");
        if charges.truthy() {
            if let Js::Arr(list) = charges {
                for level in list.iter() {
                    let over = level.obj().map(|o| (**o).clone()).unwrap_or_default();
                    levels.push(Level::new_for_family(family, Rc::new(def.spread(&over))));
                }
            }
        }
        WeaponClass { levels }
    }

    pub fn base(&self) -> &Level {
        &self.levels[0]
    }

    pub fn data_faults(&self) -> u32 {
        self.levels.iter().fold(0u32, |acc, level| acc.saturating_add(level.data_faults))
    }
}

/// The battle's weapon classes, by their DefId in the `weapon` table.
#[derive(Clone, Debug, Default)]
pub struct WeaponDefs {
    pub classes: Vec<Option<WeaponClass>>,
}

impl WeaponDefs {
    pub fn set(&mut self, id: DefId, class: WeaponClass) {
        let i = id.0 as usize;
        if self.classes.len() <= i {
            self.classes.resize(i + 1, None);
        }
        self.classes[i] = Some(class);
    }

    pub fn has(&self, id: DefId) -> bool {
        self.classes.get(id.0 as usize).is_some_and(|c| c.is_some())
    }

    pub fn class(&self, id: DefId) -> &WeaponClass {
        self.classes[id.0 as usize]
            .as_ref()
            .expect("a weapon class the battle registered")
    }
}

#[cfg(test)]
mod turret_dispenser_tests {
    use super::*;

    fn level(base: &str, ordnance_base: &str) -> Level {
        let ordnance = Js::Obj(Rc::new(JsObj { fields: vec![(Rc::from("base"), Js::Str(ordnance_base.into()))], def: None }));
        let fields = vec![(Rc::from("base"), Js::Str(base.into())), (Rc::from("ordnance"), ordnance)];
        Level::new_for_family(bfe_family::GameFamily::Swbf2, Rc::new(JsObj { fields, def: None }))
    }

    fn remote(family: bfe_family::GameFamily, guided: bool) -> Level {
        let mut droid = vec![(Rc::from("base"), Js::Str("droid".into()))];
        if guided {
            droid.push((Rc::from("GuidedMissile"), Js::Num(1.0)));
        }
        let ordnance = Js::Obj(Rc::new(JsObj { fields: droid, def: None }));
        let fields = vec![(Rc::from("base"), Js::Str("remote".into())), (Rc::from("ordnance"), ordnance)];
        Level::new_for_family(family, Rc::new(JsObj { fields, def: None }))
    }

    #[test]
    fn a_spent_rally_charge_declines_an_ammo_pickup_but_can_use_a_station() {
        use crate::combat::weapons::supply;
        let fields = vec![
            ("base".into(), Js::Str("cannon".into())),
            ("ammo".into(), Js::Num(1.)),
            ("RoundsPerClip".into(), Js::Num(1.)),
            ("RefillFromItem".into(), Js::Str("0".into())),
        ];
        let obj = Rc::new(JsObj { fields, def: None });
        let level = Level::new_for_family(bfe_family::GameFamily::Swbf2, obj.clone());
        let mut weapon = crate::gen::Weapon { per_shot: 1., ..Default::default() };
        assert!(!supply(&mut weapon, &level, 1., true));
        assert_eq!(weapon.reserve, 0.);
        assert!(supply(&mut weapon, &level, 1., false));
        assert_eq!(weapon.reserve, 1.);
        assert!(Level::new(obj).accepts_ammo_pickups);
    }

    #[test]
    fn a_2005_recon_droid_is_its_remote_weapons_droid() {
        let recon = remote(bfe_family::GameFamily::Swbf2, false);
        assert!(recon.get(K::Droid).get("base").is_str("droid"));
        assert!(!recon.get(K::Ordnance).truthy(), "the droid is launched, never fired as a round");
        assert!(!recon.cosmetic_round);
        // A guided missile is promoted by the content itself; a 2004 weapon names its droid.
        assert!(!remote(bfe_family::GameFamily::Swbf2, true).get(K::Droid).truthy());
        assert!(!remote(bfe_family::GameFamily::Swbf1, false).get(K::Droid).truthy());
    }

    #[test]
    fn a_dispenser_of_a_portable_turret_is_known_as_one() {
        // The 2005 marksman's auto turret: its item is a deployable turret.
        assert!(level("dispenser", "portableturret").turret_dispenser);
        assert!(!level("dispenser", "mine").turret_dispenser);
        assert!(!level("grenade", "portableturret").turret_dispenser);
    }

    #[test]
    fn fire_anim_defaults_to_zero_and_reads_authored_override() {
        let make = |fields: Vec<(&str, Js)>| -> Level {
            let fields = fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect();
            Level::new_for_family(bfe_family::GameFamily::Swbf2, Rc::new(JsObj { fields, def: None }))
        };
        assert_eq!(make(vec![("base", Js::Str("dispenser".into()))]).fire_anim, 0);
        assert_eq!(make(vec![("base", Js::Str("detonator".into())), ("FireAnim", Js::Num(0.0))]).fire_anim, 0);
        assert_eq!(make(vec![("base", Js::Str("dispenser".into())), ("FireAnim", Js::Num(1.0))]).fire_anim, 1);
        assert_eq!(make(vec![("base", Js::Str("remote".into())), ("FireAnim", Js::Str("1".into()))]).fire_anim, 1);
        assert_eq!(make(vec![("base", Js::Str("dispenser".into())), ("FireAnim", Js::Num(f64::NAN))]).fire_anim, 0);
    }

    #[test]
    fn weapon_data_load_validation_defaults_missing_and_sanitizes_bad_numbers() {
        // Missing delays take game defaults cleanly with zero data faults.
        let make = |fields: Vec<(&str, Js)>| -> WeaponClass {
            let fields = fields.into_iter().map(|(k, v)| (Rc::from(k), v)).collect();
            WeaponClass::new_for_family(bfe_family::GameFamily::Swbf2, Rc::new(JsObj { fields, def: None }))
        };

        let stealth = make(vec![("base", Js::Str("invisibility".into())), ("TriggerSingle", Js::Num(1.0))]);
        assert_eq!(stealth.data_faults(), 0);
        assert_eq!(stealth.base().get(K::ShotDelay).num(), 0.0);
        assert_eq!(stealth.base().get(K::InitialSalvoDelay).num(), 0.0);
        assert_eq!(stealth.base().get(K::ReloadTime).num(), 0.6);

        let grenade = make(vec![("base", Js::Str("grenade".into()))]);
        assert_eq!(grenade.data_faults(), 0);
        assert_eq!(grenade.base().get(K::ShotDelay).num(), 0.125);
        assert_eq!(grenade.base().get(K::InitialSalvoDelay).num(), 0.3);

        let repair_missing = make(vec![("base", Js::Str("repair".into()))]);
        assert_eq!(repair_missing.data_faults(), 0);
        assert_eq!(repair_missing.base().get(K::ShotDelay).num(), 0.125);

        // Explicit 0.0 ShotDelay on repair would infinite-loop: sanitized and counted.
        let repair_zero = make(vec![("base", Js::Str("repair".into())), ("ShotDelay", Js::Num(0.0))]);
        assert_eq!(repair_zero.data_faults(), 1);
        assert_eq!(repair_zero.base().get(K::ShotDelay).num(), 0.125);

        // A tiny repair delay would run the repair loop millions of times in one tick: raised to the
        // floor and counted. A delay at the floor or above is kept.
        let repair_tiny = make(vec![("base", Js::Str("repair".into())), ("ShotDelay", Js::Num(1e-9))]);
        assert_eq!(repair_tiny.data_faults(), 1);
        assert_eq!(repair_tiny.base().get(K::ShotDelay).num(), MIN_REPAIR_DELAY);
        let repair_floor = make(vec![("base", Js::Str("repair".into())), ("ShotDelay", Js::Num(MIN_REPAIR_DELAY))]);
        assert_eq!(repair_floor.data_faults(), 0);
        let repair_sound = make(vec![("base", Js::Str("repair".into())), ("ShotDelay", Js::Num(0.1))]);
        assert_eq!((repair_sound.data_faults(), repair_sound.base().get(K::ShotDelay).num()), (0, 0.1));

        // Explicit -1 RoundsPerClip is valid bottomless in 2004 (0 faults).
        let bottomless_2004 = make(vec![("base", Js::Str("cannon".into())), ("RoundsPerClip", Js::Num(-1.0))]);
        assert_eq!(bottomless_2004.data_faults(), 0);

        // Explicit NaN, Infinity, negative delays, huge counts, and NaN pattern coordinates are sanitized and counted.
        let bad_pattern = Js::Arr(Rc::new(vec![Js::Arr(Rc::new(vec![Js::Num(f64::NAN), Js::Num(1.5)]))]));
        let bad_swings = Js::Arr(Rc::new(vec![Js::Obj(Rc::new(JsObj {
            fields: vec![(Rc::from("duration"), Js::Num(0.0)), (Rc::from("hit"), Js::Num(f64::NAN))],
            def: None,
        }))]));
        let bad = make(vec![
            ("base", Js::Str("cannon".into())),
            ("ShotDelay", Js::Num(f64::NAN)),
            ("InitialSalvoDelay", Js::Num(-1.0)),
            ("ReloadTime", Js::Num(f64::INFINITY)),
            ("SalvoCount", Js::Num(f64::INFINITY)),
            ("ShotsPerSalvo", Js::Num(9999.0)),
            ("ShotPatternPitchYaw", bad_pattern),
            ("swings", bad_swings),
        ]);
        assert!(bad.data_faults() >= 8, "expected >= 8 faults, got {}", bad.data_faults());
        assert_eq!(bad.base().get(K::ShotDelay).num(), 0.0);
        assert_eq!(bad.base().get(K::InitialSalvoDelay).num(), 0.0);
        assert_eq!(bad.base().get(K::ReloadTime).num(), 0.6);
        assert_eq!(bad.base().get(K::SalvoCount).num(), 1.0);
        assert_eq!(bad.base().get(K::ShotsPerSalvo).num(), 1.0);
        assert_eq!(bad.base().get(K::ShotPatternPitchYaw).at(0).at(0).num(), 0.0);
        assert_eq!(bad.base().get(K::ShotPatternPitchYaw).at(0).at(1).num(), 1.5);
        assert_eq!(bad.base().swings.entries()[0].duration, 1.0);
        assert_eq!(bad.base().swings.entries()[0].hit, 0.5);
    }
}
