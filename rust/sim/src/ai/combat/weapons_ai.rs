//! How a Classic bot uses its weapons: what
//! it knows about each weapon, which weapon it picks for a target, and how
//! its controller's two fire requests become trigger presses.

use std::collections::HashMap;
use crate::ai::owned::scratch::Inline;
use std::{rc::Rc,cell::RefCell};
use three::Vector3;

use super::aim::{is_cannon, is_launcher, lead_point, resolve};
use super::math::{angle, dot32, f, length_sq32, lookup_cos, normalize_or_x, FLT_MAX};
use super::world::{draw_int, draw_range, index_of, Gen, Obj, QueryFilter, Ref, UnitView, World};
use crate::combat::defs::{Js, JsObj};

const INT_MAX: f64 = 2147483647.0;

/// `ENGINE_DEFAULTS`.
pub const DEFAULT_MIN_RANGE: f64 = 0.0;
pub const DEFAULT_OPTIMAL_RANGE: f64 = 30.0;
pub const DEFAULT_MAX_RANGE: f64 = 60.0;
pub const DEFAULT_RELATION_MASK: u32 = 1;
pub const DEFAULT_CATEGORY_MASK: u32 = 0xffff_ff9f;
pub const DEFAULT_BARRAGE_MIN: f64 = 3.0;
pub const DEFAULT_BARRAGE_MAX: f64 = 6.0;
pub const DEFAULT_BARRAGE_DELAY: f64 = 2.0;

/// A weapon class record's AI view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponAi {
    pub min_range: f64,
    pub optimal_range: f64,
    pub max_range: f64,
    /// `implicitRange` (truthy).
    pub implicit_range: bool,
    pub extreme_range: f64,
    pub relation_mask: u32,
    pub category_mask: u32,
    pub ai_category_mask: u32,
    pub barrage_min: f64,
    pub barrage_max: f64,
    pub barrage_delay: f64,
    /// `triggerSingle` (truthy).
    pub trigger_single: bool,
    pub zoom_max: f64,
    pub action: f64,
    pub swbf2_action: f64,
    /// Immutable definition flags used by consumeFire and prepareSpread.
    pub cannon: bool,
    pub authored_yaw: bool,
}

/// A side's ai.json weapon record as registerAIData keeps it (its `ai`,
/// and its charge levels' `at` and `ai`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Registered {
    pub ai: Js,
    pub levels: Vec<(Js, Js)>,
}

const TRAIT_TRIGGER_SINGLE:u8=1;
const TRAIT_CANNON:u8=2;
const TRAIT_AUTHORED_YAW:u8=4;
const TRAIT_SNIPER:u8=8;
fn weapon_traits(ai:&WeaponAi)->u8 {
    (if ai.trigger_single {TRAIT_TRIGGER_SINGLE}else{0})|
    (if ai.cannon {TRAIT_CANNON}else{0})|
    (if ai.authored_yaw {TRAIT_AUTHORED_YAW}else{0})|
    (if ai.trigger_single&&ai.zoom_max>=6. {TRAIT_SNIPER}else{0})
}
#[derive(Clone,Debug)]
struct Prepared {
    // Retaining the definition prevents reuse of its numeric address key.
    _definition:Rc<JsObj>,ai:WeaponAi,traits:u8,
}

/// the weapons' AI records by class name. The
/// JavaScript's map is the process's and is never cleared (quirks
/// P16-1); a battle holds its own here.
#[derive(Clone, Debug, Default)]
pub struct WeaponAiTable {
    pub registered: HashMap<String, Registered>,
    prepared:HashMap<usize,Prepared>,
    sealed:bool,
}

impl WeaponAiTable {
    /// `registerAIData(aiJson)`: every weapon record
    /// with an `ai` (the later side's wins a shared name).
    pub fn register(&mut self, weapons: &[(String, Registered)]) -> usize {
        assert!(!self.sealed,"AI weapon records are loaded before native play");
        self.prepared.clear();
        let mut n = 0;
        for (name, rec) in weapons {
            if !rec.ai.truthy() {
                continue;
            }
            self.registered.insert(name.clone(), rec.clone());
            n += 1;
        }
        n
    }

    /// `registeredAI(def)`.
    fn registered_ai(&self, def: &JsObj) -> Option<Js> {
        let class = def.get("class").str()?;
        let rec = self.registered.get(class)?;
        let at = def.get("at");
        if !at.is_undefined() && !rec.levels.is_empty() {
            let at = f(at.num());
            if let Some((_, ai)) = rec.levels.iter().find(|(l_at, _)| f(l_at.num()) == at) {
                if ai.truthy() {
                    return Some(ai.clone());
                }
            }
        }
        if rec.ai.is_nullish() {
            None
        } else {
            Some(rec.ai.clone())
        }
    }

    /// `weaponAI(def)`: its own `ai`, else the registered
    /// record of its class, else the engine defaults and its flags.
    /// Resolve all definition names once, retaining the objects so pointer
    /// identity cannot be recycled while a prepared numeric record is live.
    pub fn prepare_class(&mut self,class:&crate::combat::defs::WeaponClass) {
        self.prepared.reserve(class.levels.len());
        for level in &class.levels {
            let record=self.read_weapon_ai(&level.obj);
            self.prepared.insert(Rc::as_ptr(&level.obj) as usize,Prepared {_definition:level.obj.clone(),ai:record,traits:weapon_traits(&record)});
        }
    }
    pub fn seal(&mut self) {self.sealed=true;}
    /// A subsequent battle loads new sides before services share the table.
    /// registerAIData clears prepared records at its usual observation point.
    pub(crate) fn resume(&mut self) {self.sealed=false;}
    pub fn weapon_ai(&self,def:&JsObj)->WeaponAi {
        if let Some(record)=self.prepared.get(&(def as *const JsObj as usize)) {return record.ai;}
        assert!(!self.sealed,"native AI weapon definition was not prepared");
        self.read_weapon_ai(def)
    }
    // consumeFire and prepareSpread need only immutable flags. Returning a
    // byte avoids copying every range, mask and barrage number for that read.
    fn traits(&self,def:&JsObj)->u8 {
        if let Some(record)=self.prepared.get(&(def as *const JsObj as usize)) {return record.traits;}
        assert!(!self.sealed,"native AI weapon definition was not prepared");
        weapon_traits(&self.read_weapon_ai(def))
    }
    fn read_weapon_ai(&self, def: &JsObj) -> WeaponAi {

        let own = def.get("ai");
        let rec: Option<Js> = if own.is_nullish() { self.registered_ai(def) } else { Some(own.clone()) };
        let rec = rec.filter(|r| r.truthy());
        let undefined = Js::Undefined;
        let ai_get = |key: &str| -> Js {
            match &rec {
                Some(r) => r.get(key).clone(),
                None => undefined.clone(),
            }
        };
        // Without a record, the flattened keys a class record may carry.
        let raw = |key: &str| -> Option<f64> {
            if rec.is_some() {
                None
            } else {
                num(def.get(key))
            }
        };
        let flags = if rec.is_none() { Some(mask_from_flags(def)) } else { None };
        let pick = |key: &str, raw_key: &str, d: f64| -> f64 {
            let v = ai_get(key);
            if !v.is_nullish() {
                v.num()
            } else {
                raw(raw_key).unwrap_or(d)
            }
        };
        let implicit = {
            let v = ai_get("implicitRange");
            if !v.is_nullish() {
                v.truthy()
            } else {
                raw("MaxRange").is_none()
            }
        };
        let extreme = {
            let v = ai_get("extremeRange");
            if !v.is_nullish() {
                v.num()
            } else {
                let e = num(def.get("ExtremeRange"));
                let l = num(def.get("LockOnRange"));
                // num(x) || 0
                let e = match e {
                    Some(x) if !(x == 0.0 || x.is_nan()) => x,
                    _ => 0.0,
                };
                let l = match l {
                    Some(x) if !(x == 0.0 || x.is_nan()) => x,
                    _ => 0.0,
                };
                v8math::max(e, l)
            }
        };
        let relation = {
            let v = ai_get("relationMask");
            if !v.is_nullish() {
                v8math::to_uint32(v.num())
            } else {
                flags.map(|f| f.0).unwrap_or(DEFAULT_RELATION_MASK)
            }
        };
        let category = {
            let v = ai_get("categoryMask");
            if !v.is_nullish() {
                v8math::to_uint32(v.num())
            } else {
                flags.map(|f| f.1).unwrap_or(DEFAULT_CATEGORY_MASK)
            }
        };
        let ai_category = flags.map(|f| f.2).unwrap_or(DEFAULT_CATEGORY_MASK);
        let trigger_single = def.get("base").is_str("melee") || {
            let v = ai_get("triggerSingle");
            if !v.is_nullish() {
                v.truthy()
            } else {
                def.get("TriggerSingle").num() > 0.0
            }
        };
        let zoom_max = {
            let v = ai_get("zoomMax");
            if !v.is_nullish() {
                v.num()
            } else {
                def.get("ZoomMax").or(1.0)
            }
        };
        let action = {
            let v = ai_get("action");
            if !v.is_nullish() {
                v.num()
            } else {
                action_of(def.get("AnimationBank"))
            }
        };
        let swbf2_action = if matches!(def.get("base").str(), Some("melee" | "meleethrow")) {
            action::MELEE
        } else {
            action
        };
        WeaponAi {
            min_range: f(pick("minRange", "MinRange", DEFAULT_MIN_RANGE)),
            optimal_range: f(pick("optimalRange", "OptimalRange", DEFAULT_OPTIMAL_RANGE)),
            max_range: f(pick("maxRange", "MaxRange", DEFAULT_MAX_RANGE)),
            implicit_range: implicit,
            extreme_range: f(extreme),
            relation_mask: relation,
            category_mask: category,
            ai_category_mask: ai_category,
            barrage_min: pick("barrageMin", "BarrageMin", DEFAULT_BARRAGE_MIN),
            barrage_max: pick("barrageMax", "BarrageMax", DEFAULT_BARRAGE_MAX),
            barrage_delay: f(pick("barrageDelay", "BarrageDelay", DEFAULT_BARRAGE_DELAY)),
            trigger_single,
            zoom_max: f(zoom_max),
            action,
            swbf2_action,
            cannon: is_cannon(Some(def)),
            authored_yaw: def.get("YawSpread").truthy(),
        }
    }
}

/// `num(value)`: a flattened key's number
/// (Number.parseFloat of its text), undefined for nothing or no number.
pub fn num(value: &Js) -> Option<f64> {
    let text = match value {
        Js::Undefined | Js::Null => return None,
        Js::Str(s) if s.is_empty() => return None,
        Js::Str(s) => s.to_string(),
        Js::Num(x) => jsrt::numfmt::number_to_string(*x),
        Js::Bool(b) => if *b { "true".into() } else { "false".into() },
        Js::Arr(items) => items
            .iter()
            .map(|x| match x {
                Js::Undefined | Js::Null => String::new(),
                Js::Num(n) => jsrt::numfmt::number_to_string(*n),
                Js::Str(s) => s.to_string(),
                Js::Bool(b) => b.to_string(),
                _ => "[object Object]".into(),
            })
            .collect::<Vec<_>>()
            .join(","),
        Js::Obj(_) => "[object Object]".into(),
    };
    let n = bfe_content::js::parse_float(&text);
    if n.is_finite() {
        Some(n)
    } else {
        None
    }
}

/// `maskFromFlags(def)`: TargetAll first, then each
/// flag its bit; the 2005 AI category mask starts from the same default
/// independently and applies only `AITarget*` overrides.
fn mask_from_flags(def: &JsObj) -> (u32, u32, u32) {
    let mut relation = DEFAULT_RELATION_MASK;
    let mut category = DEFAULT_CATEGORY_MASK;
    let mut ai_category = DEFAULT_CATEGORY_MASK;
    let truthy_number = |v: &Js| {
        let n = v.num();
        !(n == 0.0 || n.is_nan())
    };
    let all = def.get("TargetAll");
    if !all.is_undefined() {
        category = if truthy_number(all) { 0xffff_ffff } else { 0 };
    }
    for (key, bit) in [("TargetEnemy", 1u32), ("TargetNeutral", 2), ("TargetFriendly", 4)] {
        let v = def.get(key);
        if !v.is_undefined() {
            relation = if truthy_number(v) { relation | bit } else { relation & !bit };
        }
    }
    for (key, bit) in [
        ("TargetPerson", 1u32),
        ("TargetAnimal", 2),
        ("TargetDroid", 4),
        ("TargetVehicle", 8),
        ("TargetBuilding", 16),
        ("TargetBuildingDead", 32),
        ("TargetBuildingUnbuilt", 64),
    ] {
        let v = def.get(key);
        if !v.is_undefined() {
            category = if truthy_number(v) { category | bit } else { category & !bit };
        }
    }
    let ai_all = def.get("AITargetAll");
    if !ai_all.is_undefined() {
        ai_category = if truthy_number(ai_all) { 0xffff_ffff } else { 0 };
    }
    for (key, bit) in [
        ("AITargetPerson", 1u32),
        ("AITargetAnimal", 2),
        ("AITargetDroid", 4),
        ("AITargetVehicle", 8),
        ("AITargetBuilding", 16),
        ("AITargetBuildingDead", 32),
        ("AITargetBuildingUnbuilt", 64),
    ] {
        let v = def.get(key);
        if !v.is_undefined() {
            ai_category = if truthy_number(v) { ai_category | bit } else { ai_category & !bit };
        }
    }
    (relation, category, ai_category)
}

/// String(x) of a definition's value (for its lower-cased names).
pub fn js_string(v: &Js) -> String {
    match v {
        Js::Undefined => "undefined".into(),
        Js::Null => "null".into(),
        Js::Bool(b) => b.to_string(),
        Js::Num(x) => jsrt::numfmt::number_to_string(*x),
        Js::Str(s) => s.to_string(),
        Js::Arr(items) => items.iter().map(|x| if x.is_nullish() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        Js::Obj(_) => "[object Object]".into(),
    }
}

/// `actionOf(bank)`: the AnimationBank's action class.
pub fn action_of(bank: &Js) -> f64 {
    const BANKS: [&str; 10] = ["rifle", "bazooka", "pistol", "grenade", "tool", "lightsabre", "sbdroid", "bdroid", "cannon", "gam"];
    const ACTION: [f64; 10] = [1.0, 3.0, 0.0, 2.0, 6.0, 4.0, 1.0, 1.0, 3.0, 4.0];
    let text = if bank.is_nullish() { String::new() } else { js_string(bank) };
    let lower = text.to_lowercase();
    let i = BANKS.iter().position(|b| *b == lower).unwrap_or(0);
    ACTION[i]
}

/// `ACTION`.
pub mod action {
    pub const PISTOL: f64 = 0.0;
    pub const RIFLE: f64 = 1.0;
    pub const GRENADE: f64 = 2.0;
    pub const LAUNCHER: f64 = 3.0;
    pub const MELEE: f64 = 4.0;
    pub const TOOL: f64 = 6.0;
}

// ---------------------------------------------------------------------------
// Entity facts.

/// `infantryKind`.
fn infantry_kind(kind: f64) -> bool {
    kind == 0.0 || kind == 1.0 || kind == 3.0
}

/// `forwardSpeed(unit)`: the class's ForwardSpeed, else
/// MaxSpeed, as float32.
pub fn forward_speed(u: &UnitView) -> f64 {
    let Some(c) = &u.class else { return 0.0 };
    let v = if !c.forward_speed.is_nullish() {
        c.forward_speed.num()
    } else if !c.max_speed.is_nullish() {
        c.max_speed.num()
    } else {
        0.0
    };
    f(v)
}

/// `categoryOf(unit)`: person 0, animal 1, droid 2,
/// vehicle 3, building 4 (NaN for a HealthType naming an inherited
/// property of a plain object).
pub fn category_of(u: &UnitView) -> f64 {
    if let Some(c) = u.category {
        if c.is_finite() && c.fract() == 0.0 {
            return c;
        }
    }
    if let Some(category)=u.class.as_ref().and_then(|c|c.prepared_category) {return category;}
    let raw = u.class.as_ref().map(|c| c.health_type.clone()).unwrap_or_default();
    let text = if raw.is_nullish() { String::new() } else { js_string(&raw) };
    match text.to_lowercase().as_str() {
        "person" => return 0.0,
        "animal" => return 1.0,
        "droid" => return 2.0,
        "vehicle" => return 3.0,
        "building" => return 4.0,
        // `type in CATEGORIES` finds Object.prototype's own lower-case
        // names; CATEGORIES[type] is then a function or an object.
        "constructor" | "__proto__" => return f64::NAN,
        _ => {}
    }
    let k = u.kind;
    if k == 2.0 || k == 5.0 || k == 6.0 {
        return 3.0;
    }
    if k == 8.0 || k == 9.0 {
        return 4.0;
    }
    0.0
}

/// `1 << x` (ToInt32, shift count & 31).
pub fn shl1(x: f64) -> u32 {
    1u32 << ((v8math::to_int32(x) as u32) & 31)
}

/// `relationBit(relation)`.
pub fn relation_bit(relation: f64) -> u32 {
    shl1(relation + 1.0)
}

// ---------------------------------------------------------------------------
// Ranges.

/// `effectiveRange(unit, controller, def)`.
pub fn effective_range(table: &WeaponAiTable, kind: f64, range_scale: Option<f64>, def: &JsObj) -> f64 {
    let a = table.weapon_ai(def);
    let mut r = a.max_range;
    if a.implicit_range && !infantry_kind(kind) {
        r = f(r + r);
    }
    let k = f(range_scale.unwrap_or(1.0));
    let kr = f(k * r);
    if kr <= a.extreme_range {
        return kr;
    }
    if a.extreme_range <= r {
        r
    } else {
        a.extreme_range
    }
}

/// `expandedRange(unit, controller, def)`.
pub fn expanded_range(table: &WeaponAiTable, u: &UnitView, range_scale: Option<f64>, def: &JsObj) -> f64 {
    expanded_motion_range(table,u.kind,forward_speed(u),range_scale,def)
}
fn expanded_motion_range(table:&WeaponAiTable,kind:f64,speed:f64,range_scale:Option<f64>,def:&JsObj)->f64 {
    f(effective_range(table,kind,range_scale,def)+f(speed*5.0))
}

/// `maxExpandedRange(unit, controller)`.
pub fn max_expanded_range<W:World+?Sized>(w:&W,table:&WeaponAiTable,unit:Obj,range_scale:Option<f64>)->f64 {
    let mut best=0.;let (kind,speed)=w.unit_weapon_motion(unit);
    for i in 0..w.weapon_count(unit) {
        w.visit_weapon_levels(unit,i,&mut |level| {let r=expanded_motion_range(table,kind,speed,range_scale,level);if best<=r {best=r;}});
    }
    best
}

/// `selectedWeapon(unit, controller)`: the current
/// weapon of the AI's channel (the arsenal index; no fallback).
pub fn selected_weapon<W: World + ?Sized>(w: &W, unit: Obj, controller: Option<Obj>) -> Option<usize> {
    if !w.has_arsenal(unit) {return None;}
    let channel = controller.and_then(|c| w.ctl(c).perception.as_ref().map(|p| p.fire.channel)).unwrap_or(0.0);
    w.current_weapon(unit,channel)
}

/// The unit's weapon `index`'s current def.
pub fn def_at<W: World + ?Sized>(w: &W, unit: Obj, index: usize) -> Rc<JsObj> {
    w.weapon_definition(unit,index).expect("arsenal member")
}

/// `sensorRange(unit, controller)`.
pub fn sensor_range<W: World + ?Sized>(w: &W, table: &WeaponAiTable, unit: Obj, controller: Obj) -> f64 {
    match selected_weapon(w, unit, Some(controller)) {
        Some(i) => {
            let def = def_at(w, unit, i);
            let rs = w.ctl(controller).range_scale;
            let (kind,speed)=w.unit_weapon_motion(unit);
            expanded_motion_range(table,kind,speed,rs,&def)
        }
        None => 0.0,
    }
}

/// `lowerBand(unit, controller)`.
pub fn lower_band<W: World + ?Sized>(w: &W, table: &WeaponAiTable, unit: Obj, controller: Obj) -> f64 {
    let Some(i) = selected_weapon(w, unit, Some(controller)) else { return 0.0 };
    let a = table.weapon_ai(&def_at(w, unit, i));
    let lo = f(a.min_range + 10.0);
    if a.optimal_range <= lo {
        a.optimal_range
    } else {
        lo
    }
}

/// `upperBand(unit, controller, sight)`.
pub fn upper_band<W: World + ?Sized>(w: &W, table: &WeaponAiTable, unit: Obj, controller: Obj, sight: f64) -> f64 {
    let Some(i) = selected_weapon(w, unit, Some(controller)) else { return 0.0 };
    let def = def_at(w, unit, i);
    let a = table.weapon_ai(&def);
    let e = f(effective_range(table, w.unit_scalars(unit).kind, w.ctl(controller).range_scale, &def) - 10.0);
    let hi = if e <= a.optimal_range { a.optimal_range } else { e };
    let s = f(sight - 10.0);
    if s <= hi {
        s
    } else {
        hi
    }
}

// ---------------------------------------------------------------------------
// Ammunition.

/// `ammoCount(weapon)`.
pub fn ammo_count(wv: &super::world::WeaponView) -> f64 {
    if wv.bottomless || wv.reserve == f64::INFINITY {
        return INT_MAX;
    }
    v8math::trunc(f(f(wv.clip + wv.reserve) * wv.rounds.num()))
}

/// `capacity(weapon)`.
pub fn capacity(wv: &super::world::WeaponView) -> f64 {
    let ammo = wv.def.get("ammo");
    let clips = if ammo.num() > 0.0 { ammo.num() } else { FLT_MAX };
    let rounds = if wv.bottomless { INT_MAX } else { wv.rounds.nn(1.0) };
    f(clips * rounds)
}

// ---------------------------------------------------------------------------
// Utility.

const SCALE_KEYS: [&str; 5] = ["PersonScale", "AnimalScale", "DroidScale", "VehicleScale", "BuildingScale"];

/// `typeScale(rec, category)`.
fn type_scale(rec: &Js, category: f64) -> f64 {
    let key = index_of(category).and_then(|i| SCALE_KEYS.get(i).copied());
    match key {
        Some(k) => f(rec.get(k).nn(1.0)),
        None => f(1.0),
    }
}

/// `blastFalloff`.
fn blast_falloff(distance: f64, inner: f64, outer: f64, radius: f64) -> f64 {
    let d = if radius > 0.0 { f(distance - f(radius * 0.5)) } else { f(distance) };
    if d < inner {
        return 1.0;
    }
    if d < outer {
        return f(f(outer - d) / f(outer - inner));
    }
    0.0
}

/// `blastDamage`.
fn blast_damage(explosion: &Js, category: f64, radius: f64) -> f64 {
    if !explosion.truthy() || !matches!(explosion, Js::Obj(_) | Js::Arr(_)) {
        return 0.0;
    }
    let fall = blast_falloff(2.0, f(explosion.get("DamageRadiusInner").or(0.0)), f(explosion.get("DamageRadiusOuter").or(0.0)), radius);
    let value = f(fall * f(explosion.get("Damage").or(0.0)));
    f(type_scale(explosion, category) * value)
}

/// `maxHealthOf(unit)`.
fn max_health_of(u: &UnitView) -> f64 {
    let v = if !u.combat_max_health.is_nullish() {
        u.combat_max_health.num()
    } else {
        let c = u.class.as_ref().map(|c| c.max_health.clone()).unwrap_or_default();
        if !c.is_nullish() {
            c.num()
        } else if !u.max_health.is_nullish() {
            u.max_health.num()
        } else {
            0.0
        }
    };
    f(v)
}

/// A steered rocket is a remote, but unlike a recon droid it can hit a friend on the way out.
fn mounted_rocket<W: World + ?Sized>(w: &W, owner: Obj, def: &JsObj) -> bool {
    def.get("base").is_str("remote") && def.get("droid").get("GuidedMissile").num() > 0.0
        && w.unit(owner).vehicle.is_some()
}

/// `weaponUtility(owner, weapon, target)`: (ok, score).
pub fn weapon_utility<W: World + ?Sized>(w: &mut W, table: &WeaponAiTable, owner: Obj, weapon: usize, target: Obj) -> (bool, f64) {
    weapon_utility_with_cluster(w, table, owner, weapon, target, false, false)
}

fn weapon_utility_with_cluster<W: World + ?Sized>(w: &mut W, table: &WeaponAiTable, owner: Obj, weapon: usize, target: Obj, swbf2_cluster: bool, enhanced_swbf2: bool) -> (bool, f64) {
    let def = def_at(w, owner, weapon);
    let ordnance = def.get("ordnance").clone();
    let owner_kind = w.unit_scalars(owner).kind;
    let owner_soldier = owner_kind == 0.0;
    let owner_hero = w.unit_scalars(owner).hero;
    let t = w.unit(target);
    let target_kind = t.kind;
    let accept = |score: f64| (true, f(score));
    let base = def.get("base");
    if !ordnance.truthy() && base.is_str("melee") && (target_kind == 0.0 || target_kind == 3.0) {
        return accept(1000.0);
    }
    if !w.uses_swbf2() && owner_soldier && owner_hero && is_cannon(Some(&def)) {
        return accept(1000.0);
    }
    if t.trap {
        return (false, 0.0);
    }
    let ai = table.weapon_ai(&def);
    let mask = if w.uses_swbf2() { ai.ai_category_mask } else { ai.category_mask };
    if w.uses_swbf2() {
        if mask & shl1(category_of(&t)) == 0 {
            let droideka_vehicle = target_kind == 3.0 && (mask & 8) != 0;
            let soldier_cluster = owner_soldier && target_kind == 0.0 && swbf2_cluster;
            if !droideka_vehicle && !soldier_cluster {
                return (false, 0.0);
            }
        }
    } else if owner_soldier && target_kind == 0.0 && mask & shl1(category_of(&t)) == 0 {
        return (false, 0.0);
    }
    if !ordnance.truthy() {
        // Classic excludes remotes which launch a flyer. Enhanced lets a vehicle seat
        // weigh a steered rocket by its direct hit, subject to the same AI target mask.
        if enhanced_swbf2 && mounted_rocket(w, owner, &def) {
            let damage = def.get("droid").get("GuidedMissileDamage").nn(0.0);
            if damage > 0.0 {
                return accept(damage);
            }
        }
        return (false, 0.0);
    }
    let category = category_of(&t);
    let radius = w.sphere(target).radius;
    let mut damage = f(f(ordnance.get("Damage").or(0.0)) * type_scale(&ordnance, category));
    damage = f(blast_damage(ordnance.get("ExplosionImpact"), category, radius) + damage);
    damage = f(blast_damage(ordnance.get("ExplosionExpire"), category, radius) + damage);
    let wv = w.weapon(owner,weapon).expect("arsenal member");
    let cap = capacity(&wv);
    let value = f((if cap <= 50.0 { cap } else { 50.0 }) * damage);
    let t = w.unit(target);
    if f(max_health_of(&t) * 0.5) < value {
        return accept(damage);
    }
    let ok = owner_kind;
    if (ok == 6.0 || ok == 2.0 || ok == 8.0 || ok == 7.0) && damage > 0.0 {
        return accept(damage);
    }
    if target_kind != 6.0 && target_kind != 2.0 && (!(max_health_of(&t) < FLT_MAX) || !(target_kind == 9.0 || target_kind == 8.0)) {
        return (false, 0.0);
    }
    if !(damage > 0.0) {
        return (false, 0.0);
    }
    let b = ordnance.get("base");
    let b = b.str();
    if matches!(b, Some("grenade" | "sticky" | "haywire" | "beacon")) {
        if let Some(v) = t.velocity {
            if length_sq32(v.x, v.y, v.z) < 144.0 {
                return accept(damage);
            }
        }
        return (false, 0.0);
    }
    if matches!(b, Some("beam" | "missile" | "shell")) {
        return accept(damage);
    }
    (false, 0.0)
}

// ---------------------------------------------------------------------------
// Weapon selection.

/// selectWeapon's answer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Choice {
    pub ok: bool,
    pub index: Option<usize>,
    pub action: f64,
    pub in_band: bool,
}

impl Default for Choice {
    fn default() -> Self {
        Choice { ok: false, index: None, action: 6.0, in_band: false }
    }
}

/// The per-target-controller cluster timestamps, and the 2005 crowd answers about the target, one per shooter team.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClusterState {
    pub scan_at: f64,
    pub flagged_at: f64,
    pub generation: f64,
    pub swbf2: [CrowdAnswer; CROWD_TEAMS],
}

/// How many shooter teams' crowd answers a target keeps: one for every team a battle can have.
pub const CROWD_TEAMS: usize = 8;

/// A 2005 crowd answer about a target for one shooter team (`team` NaN: none), the body and life it was made about,
/// and when it was made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrowdAnswer {
    pub team: f64,
    pub body: Option<Obj>,
    pub life: f64,
    pub valid: bool,
    pub at: f64,
}

impl Default for CrowdAnswer {
    fn default() -> Self {
        Self { team: f64::NAN, body: None, life: f64::NAN, valid: false, at: f64::NEG_INFINITY }
    }
}

/// `clusters`: keyed by the target's controller, else
/// the target.
#[derive(Clone, Debug)]
pub struct Clusters {
    pub states: HashMap<Obj, ClusterState>,
    /// The 2005 crowd checks weapon choices asked for, waiting in the order asked (`ai::line`), answered after the
    /// AI phase (`settle_swbf2_crowds`): one request per key and shooter team, its target.
    pub asks: crate::ai::line::Line<(Obj, f64), Obj>,
}

/// Room in the line of crowd checks: one for each soldier and shooter team, every team a battle can have
/// (`CROWD_TEAMS`) asking about up to 512 soldiers (more than a battle fields).
const CROWD_ASKS: usize = 512 * CROWD_TEAMS;

impl Default for Clusters {
    fn default() -> Self {
        Self { states: HashMap::new(), asks: crate::ai::line::Line::with_capacity(CROWD_ASKS) }
    }
}

/// A 2005 crowd check a weapon choice asked for: the cluster key, the target, the shooter's team and when (s).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrowdAsk {
    pub key: Obj,
    pub target: Obj,
    pub team: f64,
    pub asked: f64,
}

/// The end-of-tick crowd checks answered in one tick, and the tick's registry queries they stay under (the 2005
/// Classic peak of the second simulation batch at Normal, 18 a tick): a rule of ours for the scans' cost. A check
/// asked `END_WAIT` (s) ago or more is answered whatever room the AI phase already filled, at most
/// `WAITED_END_CHECKS` a tick, oldest first: a check waits for room, never for ever.
const END_CHECKS: u32 = 8;
const CROWD_QUERY_ROOM: u32 = super::enhanced::QUERY_ROOM;
const END_WAIT: f64 = 0.25;
const WAITED_END_CHECKS: u32 = 2;

/// The room the end-of-tick checks have in one tick (`END_CHECKS` under the query room; past it, when the AI phase
/// left the tick `full`, `WAITED_END_CHECKS` of those that waited).
#[derive(Clone, Copy, Debug)]
pub struct CheckRoom {
    left: u32,
    past: u32,
}

impl CheckRoom {
    pub fn new(full: bool) -> Self {
        Self { left: END_CHECKS, past: if full { WAITED_END_CHECKS } else { 0 } }
    }

    /// Whether a check asked at `since` has waited long enough to go past a full tick.
    pub fn waited(&self, now: f64, since: f64) -> bool {
        now - since >= END_WAIT
    }

    /// Whether one more registry query of a check fits (in the room, or past it for one that `waited`); `take`
    /// spends it.
    pub fn fits<W: World + ?Sized>(&mut self, w: &W, waited: bool, take: bool) -> bool {
        if self.left > 0 && w.queries_this_tick() < CROWD_QUERY_ROOM {
            if take { self.left -= 1; }
            true
        } else if waited && self.past > 0 {
            if take { self.past -= 1; }
            true
        } else {
            false
        }
    }
}

impl Clusters {
    /// `clusterState(target, create)`: the key's state
    /// (made when asked), reset when a controller-less target's life moved
    /// on. Returns the key.
    pub fn state(&mut self, target: Obj, controller: Option<Obj>, generation: f64, create: bool) -> Option<Obj> {
        let key = controller.unwrap_or(target);
        if !self.states.contains_key(&key) && create {
            self.states.insert(key, ClusterState {
                scan_at: f64::NEG_INFINITY,
                flagged_at: f64::NEG_INFINITY,
                generation,
                swbf2: [CrowdAnswer::default(); CROWD_TEAMS],
            });
        }
        let s = self.states.get_mut(&key)?;
        if controller.is_none() && s.generation != generation {
            s.scan_at = f64::NEG_INFINITY;
            s.flagged_at = f64::NEG_INFINITY;
            s.generation = generation;
            s.swbf2 = [CrowdAnswer::default(); CROWD_TEAMS];
        }
        Some(key)
    }
}

/// The 2005 game's crowd check on a soldier target: it passes while more than
/// three exposed enemy soldiers stand within 9 m of him and no friendly soldier
/// does. Enclosed vehicle crew (`targetable_false`) are ignored, pure neutrals
/// do not inflate the enemy count, and mutual-friend locals (such as Jawas)
/// veto the throw. An answer stands up to one second per target and shooter team; an older one (or none for
/// this team) is asked for again and answered after the AI phase (`settle_swbf2_crowds`, a rule of ours for
/// the scans' cost), the choice meanwhile seeing no crowd.
pub(crate) fn swbf2_cluster_valid<W: World + ?Sized>(
    w: &mut W,
    clusters: &RefCell<Clusters>,
    target: Obj,
    shooter_team: f64,
    now: f64,
) -> bool {
    let t = w.unit_sensor(target);
    if t.kind != 0.0 {
        return false;
    }
    let mut c = clusters.borrow_mut();
    let Some(key) = c.state(target, t.controller, t.generation, true) else { return false };
    // The answer about this life of the target (a soldier born again stands somewhere else).
    let answer = c.states[&key].swbf2.into_iter()
        .find(|a| a.team == shooter_team && a.body == Some(target) && a.life == t.generation);
    let fresh = answer.is_some_and(|a| f(a.at + 1.0) > f(now));
    if !fresh {
        // Waits in the line (a repeated ask keeps its place); meanwhile the choice sees no crowd (the safe answer:
        // an old one may have a friend in it now).
        c.asks.ask((key, shooter_team), now, target);
    }
    fresh && answer.is_some_and(|a| a.valid)
}

/// After the AI phase (2005): the crowd checks the weapon choices asked for are answered oldest first in the room the
/// AI phase left (`CheckRoom`); when the oldest does not fit, nothing younger goes ahead of it. (The Enhanced friend
/// checks are made at once, for the shot or throw about to be made and the target the bot holds.)
pub fn settle_end_of_tick<W: World + ?Sized>(w: &mut W, enhanced: Option<&mut super::enhanced::EnhancedCombat>,
    clusters: &RefCell<Clusters>, full: bool) {
    if enhanced.is_some() && w.uses_swbf2() {
        w.note_scans_done();
    }
    let mut room = CheckRoom::new(full);
    while serve_first_crowd(w, clusters, &mut room) {}
}

/// After the AI phase, the crowd checks alone (the 2005 Classic bots, and tests): oldest first within `CheckRoom`.
pub fn settle_swbf2_crowds<W: World + ?Sized>(w: &mut W, clusters: &RefCell<Clusters>, full: bool) {
    settle_end_of_tick(w, None, clusters, full);
}

/// Answers the oldest crowd check if `room` takes it; false (it keeps its place) when it does not. An ask whose
/// target died or changed hands leaves the line unanswered, taking no room.
fn serve_first_crowd<W: World + ?Sized>(w: &mut W, clusters: &RefCell<Clusters>, room: &mut CheckRoom) -> bool {
    let now = w.time();
    let (ask, waited) = {
        let mut c = clusters.borrow_mut();
        let Some(first) = c.asks.first() else { return false };
        let waited = room.waited(now, first.since);
        if !room.fits(w, waited, false) {
            return false;
        }
        let first = c.asks.take_first().unwrap();
        (CrowdAsk { key: first.who.0, target: first.what, team: first.who.1, asked: first.since }, waited)
    };
    if !w.unit_life(ask.target).0 {
        return true;
    }
    let t = w.unit_sensor(ask.target);
    if t.kind != 0.0 || clusters.borrow_mut().state(ask.target, t.controller, t.generation, false) != Some(ask.key) {
        return true;
    }
    room.fits(w, waited, true);
    swbf2_crowd_scan(w, clusters, ask, &t.position, t.generation, now);
    true
}

/// One crowd scan round a soldier target, stored as the answer for the shooter's team.
fn swbf2_crowd_scan<W: World + ?Sized>(w: &mut W, clusters: &RefCell<Clusters>, ask: CrowdAsk, at: &Vector3, life: f64, now: f64) {
    let (target, key, shooter_team) = (ask.target, ask.key, ask.team);
    let t_position = *at;
    let found = w.query(&t_position, 9.0, QueryFilter::Except { except: Some(target) });
    let mut enemies = 0u32;
    let mut friendlies = 0u32;
    for &u in found.iter() {
        let us = w.unit_scalars(u);
        if !us.alive || (us.targetable_false && !w.cloaked(u)) || (us.kind != 0.0 && us.kind != 3.0) {
            continue;
        }
        let d2 = length_sq32(f(us.position.x - t_position.x), f(us.position.y - t_position.y), f(us.position.z - t_position.z));
        if d2.is_nan() || d2 >= 81.0 {
            continue;
        }
        let rel = w.relation(shooter_team, us.team);
        if rel > 0.0 {
            friendlies += 1;
        } else if rel < 0.0 && !us.targetable_false {
            enemies += 1;
        }
    }
    let valid = enemies > 3 && friendlies == 0;
    let mut c = clusters.borrow_mut();
    if let Some(s) = c.states.get_mut(&key) {
        s.scan_at = f(now);
        // The shooter team's own answer, else the one made longest ago: each team keeps the answer it asked for.
        let mut slot = 0;
        for (i, a) in s.swbf2.iter().enumerate() {
            if a.team == shooter_team {
                slot = i;
                break;
            }
            if a.at < s.swbf2[slot].at {
                slot = i;
            }
        }
        s.swbf2[slot] = CrowdAnswer { team: shooter_team, body: Some(target), life, valid, at: f(now) };
    }
}

/// `grenadePriority`.
fn grenade_priority(clusters: &mut Clusters, controller_roll: Option<f64>, target: &UnitView, def: &JsObj, owner_soldier: bool, now: f64) -> bool {
    if !owner_soldier || !def.get("base").is_str("grenade") {
        return false;
    }
    if let Some(key) = clusters.state(target.obj, target.controller, target.generation, false) {
        let s = clusters.states[&key];
        if f(now) < f(s.flagged_at + 5.0) {
            return true;
        }
    }
    let id = controller_roll.unwrap_or(0.0);
    id % 10.0 == v8math::trunc(v8math::trunc(now) / 3.0) % 10.0
}

/// Whether `unit` carries a loaded weapon that can engage `target` at any distance.
pub fn has_weapon_for_target<W: World + ?Sized>(w: &mut W, table: &WeaponAiTable, unit: Obj, target: Obj) -> bool {
    let count = w.weapon_count(unit);
    for i in 0..count {
        let Some(wv) = w.weapon(unit, i) else { continue };
        if !(ammo_count(&wv) > 0.0) {
            continue;
        }
        if weapon_utility(w, table, unit, i, target).0 {
            return true;
        }
    }
    false
}

/// Enhanced 2005: a grenade is not thrown at a target nearer than `GRENADE_SELF` metres (the thrower's own blast)
/// or one with a friendly soldier within `GRENADE_FRIEND` metres of it.
const GRENADE_SELF: f64 = 8.0;
const GRENADE_FRIEND: f64 = 7.0;

/// Whether a grenade at `target` would catch a friendly soldier near it (the end-of-tick check pass). Reads the
/// registry's pooled query buffer (no allocation).
pub(crate) fn grenade_endangers_friends<W: World + ?Sized>(w: &mut W, unit: Obj, target: Obj) -> bool {
    let aim = w.aim_point(target);
    blast_endangers_friends(w, unit, target, &aim, GRENADE_FRIEND)
}

fn blast_endangers_friends<W: World + ?Sized>(w: &mut W, unit: Obj, target: Obj, aim: &Vector3, radius: f64) -> bool {
    let team = w.unit_scalars(unit).team;
    let found = w.query(aim, radius, QueryFilter::Ally { except: unit, team });
    for friend in found {
        if friend == target {
            continue;
        }
        // Enclosed crew are safe. Cloaked allies are still inside the blast radius.
        let s = w.unit_scalars(friend);
        if s.alive && (!s.targetable_false || w.cloaked(friend)) && (s.kind == 0.0 || s.kind == 3.0) {
            return true;
        }
    }
    false
}

fn rocket_launcher(def: &JsObj) -> bool {
    is_launcher(Some(def)) && def.get("ordnance").get("base").is_str("missile")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RocketHold {
    NoTarget,
    Empty,
    Busy,
    TooClose,
    Blocked,
    Ally,
}

/// How far from its impact a launcher's rocket can hurt a soldier.
fn rocket_blast(def: &JsObj) -> f64 {
    let impact = def.get("ordnance").get("ExplosionImpact");
    if impact.get("Damage").or(0.) > 0. {
        v8math::max(impact.get("DamageRadiusInner").or(0.), impact.get("DamageRadiusOuter").or(0.))
    } else {
        0.
    }
}

/// Only check an actual launcher press. The target may have moved closer,
/// gone out of sight or passed a friendly soldier since the weapon choice.
fn rocket_hold<W: World + ?Sized>(w: &mut W, unit: Obj, index: usize, target: Option<Ref>) -> Option<RocketHold> {
    let Some(target) = resolve(w, target) else { return Some(RocketHold::NoTarget) };
    let weapon = w.weapon(unit, index).expect("arsenal member");
    if ammo_count(&weapon) <= 0. {
        return Some(RocketHold::Empty);
    }
    // A 2004 launcher ignores these presses. The 2005 weapon can accept a
    // held trigger on the last tick of its reload, so still check that one.
    if !w.uses_swbf2() && (weapon.reloading || weapon.busy) {
        return Some(RocketHold::Busy);
    }
    let origin = w.origin(unit);
    let aim = w.aim_point(target);
    let Some((point, body)) = w.rocket_impact(&origin, &aim, unit, target) else { return Some(RocketHold::Blocked) };
    let radius = rocket_blast(&weapon.def);
    // MinRange is a preference. A close fallback against armor can be
    // the soldier's only useful weapon even outside its preferred band.
    if radius > 0. && body.center.distance_to(&point) - 0.5 * body.radius < radius {
        return Some(RocketHold::TooClose);
    }
    if radius > 0. && blast_endangers_friends(w, unit, target, &point, radius) {
        return Some(RocketHold::Ally);
    }
    None
}

/// Whether the unit's selected weapon cannot hurt a friend standing in its line (a repair tool, a dispenser such
/// as a mine layer, a recon droid or detonator, a melee weapon): the Enhanced friend-in-line check does not hold it.
pub(crate) fn harmless_along_its_line<W: World + ?Sized>(w: &W, controller: Obj, unit: Obj) -> bool {
    selected_weapon(w, unit, Some(controller)).is_some_and(|i| {
        let def = def_at(w, unit, i);
        matches!(def.get("base").str(), Some("repair" | "dispenser" | "remote" | "detonator" | "melee" | "invisibility" | "disguise"))
            && !mounted_rocket(w, unit, &def)
    })
}

/// Enhanced 2005: whether a grenade at `target` is known clear of friends: a fresh answer (`GRENADE_REUSE` s) stands;
/// without one, when `check_now` (the target the bot holds, or the throw about to be made) the check is made at once
/// (one registry query) and kept. `None`: not known (another target with no fresh answer: nothing is asked for it,
/// so no request can wait or be lost; its throw is checked at the trigger), or the bot has no Enhanced aimer.
fn grenade_known_clear<W: World + ?Sized>(w: &mut W, controller: Obj, unit: Obj, target: Obj, now: f64, check_now: bool) -> Option<bool> {
    let known = w.ctl(controller).perception.as_ref()?.enhanced.as_ref()?.grenade_answer(target, now);
    if known.is_some() || !check_now {
        return known;
    }
    let clear = !grenade_endangers_friends(w, unit, target);
    if let Some(a) = w.ctl_mut(controller).perception.as_mut().and_then(|p| p.enhanced.as_mut()) {
        a.answer_grenade(target, now, clear);
    }
    Some(clear)
}

/// Enhanced 2005: whether a soldier about to throw its selected grenade at `target` holds the throw (with no fresh
/// answer about the target, the throw is checked at once): when a friend stands near the target or the target is within
/// the thrower's own blast (`GRENADE_SELF`), unless the target is a soldier and the thrower has no other loaded
/// weapon that can hurt it (a soldier with only grenades, or with a tool that cannot hurt a soldier, still throws at
/// a soldier: the weapon choice's rule).
/// The weapon choice is made now and then; the trigger is pulled every tick, so the rule is kept here too.
pub(crate) fn grenade_throw_held<W: World + ?Sized>(w: &mut W, table: &WeaponAiTable, controller: Obj, unit: Obj, target: Obj, now: f64) -> bool {
    if w.unit_scalars(unit).kind != 0.0 {
        return false;
    }
    // Only a soldier target makes a refused grenade a soldier's fallback (the weapon choice's rule).
    let soldier_target = w.unit_scalars(target).kind == 0.0;
    let Some(selected) = selected_weapon(w, unit, Some(controller)) else { return false };
    if !def_at(w, unit, selected).get("base").is_str("grenade") {
        return false;
    }
    // The throw about to be made is checked now when no fresh answer stands (one registry query for a throw that is
    // really made).
    let Some(clear) = grenade_known_clear(w, controller, unit, target, now, true) else { return false };
    let origin = w.origin(unit);
    let aim = w.aim_point(target);
    let near = length_sq32(f(aim.x - origin.x), f(aim.y - origin.y), f(aim.z - origin.z)) < GRENADE_SELF * GRENADE_SELF;
    if clear && !near {
        return false;
    }
    !soldier_target || (0..w.weapon_count(unit)).any(|i| {
        i != selected
            && w.weapon(unit, i).is_some_and(|wv| ammo_count(&wv) > 0.0)
            && !def_at(w, unit, i).get("base").is_str("grenade")
            && weapon_utility(w, table, unit, i, target).0
    })
}

/// `selectWeapon(controller, unit, target, switchAllowed,
/// world)`.
pub fn select_weapon<W: World + ?Sized>(w: &mut W, cx: &mut Shared, controller: Option<Obj>, unit: Obj, target: Option<Obj>, switch_allowed: bool) -> Choice {
    let mut out = Choice::default();
    let count = w.weapon_count(unit);
    let Some(target) = target else { return out };
    if count == 0 {
        return out;
    }
    let now = w.time();
    let origin = w.origin(unit);
    let aim = w.aim_point(target);
    let d2 = length_sq32(f(aim.x - origin.x), f(aim.y - origin.y), f(aim.z - origin.z));
    let shooter_scalars = w.unit_scalars(unit);
    let owner_soldier = shooter_scalars.kind == 0.0;
    let range_scale = controller.map(|c| w.ctl(c).range_scale).unwrap_or(None);
    let roll = controller.map(|c| w.ctl(c).roll);
    let swbf2 = w.uses_swbf2();
    let target_scalars = w.unit_scalars(target);
    let swbf2_cluster = if swbf2 && target_scalars.kind == 0.0 {
        swbf2_cluster_valid(w, &cx.clusters, target, shooter_scalars.team, now)
    } else {
        false
    };
    let by_damage = cx.enhanced_swbf2 && owner_soldier && matches!(target_scalars.kind, 8.0 | 9.0);
    let anti_armor = cx.enhanced() && owner_soldier && !shooter_scalars.human
        && matches!(target_scalars.kind, 2.0 | 5.0 | 6.0 | 8.0 | 9.0);
    let mut best_rocket = None;
    let mut best: Option<usize> = None;
    let mut best_score = -1.0;
    let mut best_big = false;
    let mut best_in_band = false;
    // A rule of ours: a 2005 soldier with no other weapon that can engage this target at any range (an Ewok's
    // spears and rocks are grenades; his tool cannot hurt a soldier) still throws a grenade the crowd rule
    // refused rather than stand unarmed.
    let mut grenade_fallback: Option<usize> = None;
    let mut other_weapon = false;
    let current = controller.and_then(|c| resolve(w, w.ctl(c).target));
    for i in 0..count {
        if !(ammo_count(&w.weapon(unit,i).expect("arsenal member")) > 0.0) {
            continue;
        }
        let def = def_at(w, unit, i);
        // Enhanced 2005: a grenade is refused within `GRENADE_SELF`, or when a friend is known to stand near the
        // target (`grenade_known_clear`: the target the bot holds is checked at once; another target with no fresh
        // answer is not refused, so a target only a grenade can hurt is still taken, and its throw is checked at the
        // trigger). A refused grenade stays the fallback of a soldier with no other weapon (below), so an Ewok still
        // throws rather than stand unarmed.
        let refused = cx.enhanced_swbf2 && owner_soldier && def.get("base").is_str("grenade") && {
            let aimer = controller.is_some_and(|c| w.ctl(c).perception.as_ref().is_some_and(|p| p.enhanced.is_some()));
            d2 < GRENADE_SELF * GRENADE_SELF
                || !aimer
                || controller.and_then(|c| grenade_known_clear(w, c, unit, target, now, current == Some(target))) == Some(false)
        };
        let melee_throw = swbf2 && def.get("base").is_str("meleethrow");
        if switch_allowed && melee_throw && w.melee_throw_reloading(unit) {
            continue;
        }
        let (ok, score) = weapon_utility_with_cluster(w, &cx.weapons, unit, i, target, swbf2_cluster, cx.enhanced_swbf2);
        if !ok {
            continue;
        }
        if !def.get("base").is_str("grenade") {
            other_weapon = true;
        }
        let cap = capacity(&w.weapon(unit,i).expect("arsenal member"));
        let big = cap > 20.0;
        let better = best_score < score;
        // Enhanced 2005: against a building a soldier takes the weapon that hurts it most, not the one with the
        // most rounds (a rifle scratches what his rocket launcher brings down).
        let big = big || by_damage;
        let a = cx.weapons.weapon_ai(&def);
        let range = effective_range(&cx.weapons, shooter_scalars.kind, range_scale, &def);
        if d2 <= f(a.min_range * a.min_range) || f(range * range) <= d2 {
            // Out of the band: a fallback while nothing in band is found.
            if best_in_band || melee_throw || refused {
                continue;
            }
            let (kind,speed)=w.unit_weapon_motion(unit);
            let far=expanded_motion_range(&cx.weapons,kind,speed,range_scale,&def);
            if !(d2 < f(far * far)) {
                continue;
            }
            if if best_big { big && better } else { big || better } {
                best_score = score;
                best = Some(i);
                best_big = big;
            }
            continue;
        }
        if refused {
            // Taken as the fallback even while its answer is to come: the bot takes its target meanwhile, and the
            // trigger waits for the answer (`grenade_throw_held`).
            if target_scalars.kind == 0.0 && grenade_fallback.is_none() {
                grenade_fallback = Some(i);
            }
            continue;
        }
        // Keep the ordinary choice, including the 2004 grenade roll. Utility
        // already checks the 2005 AI mask. In 2004 it only checks infantry
        // targets, so check the target category before promoting a missile.
        // A mod's blast can reach back to the shooter from anywhere in band.
        // The trigger would hold every such shot, so leave the ordinary choice.
        if anti_armor && rocket_launcher(&def) && score > 0.
            && (swbf2 || a.category_mask & shl1(category_of(&w.unit(target))) != 0)
            && best_rocket.is_none_or(|(_, damage)| score > damage)
            && { let blast = rocket_blast(&def); blast * blast < d2 }
        {
            best_rocket = Some((i, score));
        }
        let mut take = !best_in_band || (if best_big { big && better } else { big || better });
        if !swbf2 {
            let t = w.unit(target);
            if grenade_priority(&mut cx.clusters.borrow_mut(), roll, &t, &def, owner_soldier, now) {
                take = true;
            }
        } else if owner_soldier && def.get("base").is_str("grenade") {
            // The 2005 game asks this of every in-band grenade a soldier holds, whatever came before it: a
            // soldier target clears the choice, and a crowd round him (or a droideka) takes it back on a roll
            // against the team's skill; for a droideka a failed roll leaves the choice as it was.
            if target_scalars.kind == 0.0 {
                take = false;
            }
            if target_scalars.kind == 3.0 || (target_scalars.kind == 0.0 && swbf2_cluster) {
                let bot_id = v8math::to_int32(roll.unwrap_or(0.0));
                let step = v8math::trunc(f(now * 10.0)) as i32;
                let skill = w.team_skill(shooter_scalars.team);
                let limit = v8math::trunc(f(swbf2_skill_t(skill) * 100.0)) as i32;
                if bot_id.wrapping_add(step).rem_euclid(100) <= limit {
                    take = true;
                }
            }
            if !take && target_scalars.kind == 0.0 && grenade_fallback.is_none() {
                grenade_fallback = Some(i);
            }
        }
        if take {
            best_big = big;
            best_in_band = true;
            best_score = score;
            best = Some(i);
        }
    }
    if let Some((i, _)) = best_rocket.filter(|&(_, damage)| damage > best_score) {
        best = Some(i);
    }
    if best.is_none() && !other_weapon {
        if let Some(i) = grenade_fallback {
            best = Some(i);
            best_in_band = true;
        }
    }
    let Some(best) = best else { return out };
    let best_def = def_at(w, unit, best);
    out.ok = true;
    out.index = Some(best);
    let best_ai = cx.weapons.weapon_ai(&best_def);
    out.action = if swbf2 { best_ai.swbf2_action } else { best_ai.action };
    out.in_band = best_in_band;
    if switch_allowed && selected_weapon(w, unit, controller) != Some(best) {
        if let Some(c) = controller {
            switch_weapon(w, c, unit, best);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The controller's weapon state.

/// A run-length button.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Button {
    pub count: f64,
    pub code: f64,
}

/// The automatic cannon's burst.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Burst {
    pub state: f64,
    pub heat_limit: f64,
    pub last_end: f64,
    pub saved_ammo: f64,
    pub count: f64,
}

impl Default for Burst {
    fn default() -> Self {
        Burst { state: 0.0, heat_limit: 0.0, last_end: -100.0, saved_ammo: 0.0, count: 0.0 }
    }
}

/// `FireControl`.
#[derive(Clone, Debug, PartialEq)]
pub struct FireControl {
    pub channel: f64,
    pub buttons: [Button; 2],
    /// Observation only. The Enhanced infantry rocket check that refused this tick's press.
    pub rocket_hold: Option<RocketHold>,
    pub last_release: f64,
    pub charging: bool,
    pub hold: f64,
    pub sniper_active: bool,
    pub sniper_deadline: f64,
    pub single_waiting: bool,
    pub single_deadline: f64,
    pub melee_fire_raw: bool,
    pub burst: Burst,
    pub weapon_target: Option<Ref>,
    pub protected: Inline<Ref,8>,
}

impl Default for FireControl {
    fn default() -> Self {
        FireControl {
            channel: 0.0,
            buttons: [Button::default(); 2],
            rocket_hold: None,
            last_release: -1.0,
            charging: false,
            hold: 0.0,
            sniper_active: false,
            sniper_deadline: 0.0,
            single_waiting: true,
            single_deadline: -1.0,
            melee_fire_raw: false,
            burst: Burst::default(),
            weapon_target: None,
            protected: Inline::default(),
        }
    }
}

impl FireControl {
    /// `reset()` (the burst keeps all but its state).
    pub fn reset(&mut self) {
        self.channel = 0.0;
        self.rocket_hold = None;
        for b in &mut self.buttons {
            b.count = 0.0;
            b.code = 0.0;
        }
        self.last_release = -1.0;
        self.charging = false;
        self.hold = 0.0;
        self.sniper_active = false;
        self.sniper_deadline = 0.0;
        self.single_waiting = true;
        self.single_deadline = -1.0;
        self.melee_fire_raw = false;
        self.burst.state = 0.0;
        self.weapon_target = None;
        self.protected.clear();
    }
}

/// What the combat services share across controllers: the weapons' AI
/// records, the cluster timestamps.
#[derive(Debug,Default)]
pub struct Shared {
    pub weapons:Rc<WeaponAiTable>,
    pub clusters:Rc<RefCell<Clusters>>,
    /// Enhanced 2004 shares infantry rocket decisions with Enhanced 2005.
    pub enhanced_swbf1:bool,
    /// The battle is a 2005 one with the Enhanced AI setting (its weapon choice adds the Enhanced rules).
    pub enhanced_swbf2:bool,
}
impl Clone for Shared {
    fn clone(&self)->Self {Self {weapons:self.weapons.clone(),clusters:Rc::new(RefCell::new(self.clusters.borrow().clone())),enhanced_swbf1:self.enhanced_swbf1,enhanced_swbf2:self.enhanced_swbf2}}
}
impl Shared {
    /// Native vehicle dispatch and combat use the same cluster authority. A
    /// scope borrows it only for the pure edit, never across a world query.
    pub fn share(&self)->Self {Self {weapons:self.weapons.clone(),clusters:self.clusters.clone(),enhanced_swbf1:self.enhanced_swbf1,enhanced_swbf2:self.enhanced_swbf2}}
    fn enhanced(&self) -> bool { self.enhanced_swbf1 || self.enhanced_swbf2 }
    pub fn register(&mut self,records:&[(String,Registered)])->usize {
        Rc::get_mut(&mut self.weapons).expect("AI records load before native services bind").register(records)
    }
    pub fn prepare_class(&mut self,class:&crate::combat::defs::WeaponClass) {
        Rc::get_mut(&mut self.weapons).expect("AI classes load before native services bind").prepare_class(class);
    }
    pub fn begin(&mut self,targets:usize) {
        Rc::get_mut(&mut self.weapons).expect("AI load completes before native services bind").seal();
        self.clusters.borrow_mut().states.reserve(targets);
    }
}

fn fire_mut<W: World + ?Sized>(w: &mut W, controller: Obj) -> Option<&mut FireControl> {
    w.ctl_mut(controller).perception.as_mut().map(|p| &mut p.fire)
}

/// `switchWeapon(controller, unit, index)`.
pub fn switch_weapon<W: World + ?Sized>(w: &mut W, controller: Obj, unit: Obj, index: usize) -> bool {
    let has_fire = w.ctl(controller).perception.is_some();
    let channel = match w.weapon(unit,index) {
        Some(wv) => wv.channel.clone(),
        None => return false,
    };
    if !has_fire {
        return false;
    }
    // A 2005 weapon on a seat may name a fire channel outside the two buttons (a guided rocket names 2): it takes
    // the button of its place in the seat.
    let mut channel = channel.num();
    if w.uses_swbf2() && channel != 0.0 && channel != 1.0 { channel = (index as f64).min(1.0); }
    let fire = fire_mut(w, controller).unwrap();
    fire.sniper_active = false;
    fire.single_waiting = true;
    fire.single_deadline = -1.0;
    fire.melee_fire_raw = false;
    fire.last_release = -1.0;
    fire.charging = false;
    fire.burst.state = 0.0;
    fire.channel = channel;
    w.arsenal_select(unit, index)
}

/// `setTarget(controller, unit, target, world)`.
pub fn set_target<W: World + ?Sized>(w: &mut W, table: &WeaponAiTable, controller: Obj, unit: Option<Obj>, target: Option<Obj>) {
    let r = target.map(|t| Ref { obj: t, generation: w.unit_scalars(t).generation });
    w.ctl_mut(controller).target = r;
    if w.ctl(controller).perception.is_none() {
        return;
    }
    let Some(unit) = unit else { return };
    let Some(index) = selected_weapon(w, unit, Some(controller)) else { return };
    let mut kept = target;
    if let Some(t) = target {
        let a = table.weapon_ai(&def_at(w, unit, index));
        let (ut, tt) = (w.unit_scalars(unit).team, w.unit_scalars(t).team);
        let rel = w.relation(ut, tt);
        let mask = if w.uses_swbf2() { a.ai_category_mask } else { a.category_mask };
        if a.relation_mask & relation_bit(rel) == 0 || mask & shl1(category_of(&w.unit(t))) == 0 {
            kept = None;
        }
    }
    let kr = kept.map(|k| Ref { obj: k, generation: w.unit_scalars(k).generation });
    fire_mut(w, controller).unwrap().weapon_target = kr;
}

/// `pressButton(button, down)`.
pub fn press_button(button: &mut Button, down: bool) {
    let c = button.count;
    if !down {
        if c == 0.0 {
            button.count = -2.0;
        } else if c > 0.0 {
            button.code = if c < 70.0 { 1.0 } else { 0.0 };
            button.count = -1.0;
        } else {
            button.count = v8math::max(c - 1.0, -100.0);
        }
        return;
    }
    if c == 0.0 {
        button.count = 2.0;
    } else if c < 0.0 {
        if button.code == 1.0 {
            button.code = 2.0;
        }
        button.count = 1.0;
    } else {
        button.code = if c < 70.0 { 0.0 } else { 3.0 };
        button.count = v8math::min(c + 1.0, 100.0);
    }
}

/// `triggerFromCounts(previous, current)`: (held, pressed).
pub fn trigger_from_counts(previous: f64, current: f64) -> (bool, bool) {
    (current > 0.0, current > 0.0 && !(previous > 0.0))
}

// ---------------------------------------------------------------------------
// The fire-request consumer.

/// `consumeFire(controller, unit, world)`: writes the
/// unit's intent buttons and returns the shaped request.
pub fn consume_fire<W: World + ?Sized>(w: &mut W, cx: &mut Shared, controller: Obj, unit: Option<Obj>) -> bool {
    consume_fire_held(w, cx, controller, unit, false)
}

/// [`consume_fire`]. `hold_charge` (Enhanced 2005: a friend in the line of fire or near the grenade's mark): a
/// charge the bot is building is held rather than let go, since letting go of a charging weapon fires it.
pub fn consume_fire_held<W: World + ?Sized>(w: &mut W, cx: &mut Shared, controller: Obj, unit: Option<Obj>, hold_charge: bool) -> bool {
    if w.ctl(controller).perception.is_none() {
        return false;
    }
    let Some(unit) = unit else { return false };
    let now = w.time();
    let weapon = selected_weapon(w, unit, Some(controller));
    let (fire_a, fire_b, target) = {
        let c = w.ctl(controller);
        (c.fire_a, c.fire_b, c.target)
    };
    let mut request = fire_a;
    let mut melee_fire_raw = false;
    let mut held_rocket = None;
    if let Some(index) = weapon {
        if !fire_a && fire_b {
            if let Some(t) = resolve(w, target) {
                request = validate_fire(w, &cx.weapons, controller, unit, t);
            }
        }
        let def = def_at(w, unit, index);
        melee_fire_raw = request && def.get("base").is_str("melee");
        if w.weapon_chargeable(unit,index) {
            request = charge_request(w, controller, unit, index, request, now, hold_charge);
        } else {
            let traits=cx.weapons.traits(&def);
            if traits&TRAIT_TRIGGER_SINGLE!=0 {
                request = semiauto_request(w, &cx.weapons, controller, unit, index, request, now);
            } else if traits&TRAIT_CANNON!=0 {
                request = burst_request(w, &cx.weapons, controller, unit, index, request, now);
            }
        }
        if request && protected_veto(w, controller, unit, Some(index), cx.enhanced_swbf2) {
            request = false;
        }
        if request {
            let rocket = cx.enhanced() && rocket_launcher(&def) && {
                let shooter = w.unit_scalars(unit);
                shooter.kind == 0. && !shooter.human
            };
            if rocket {
                held_rocket = rocket_hold(w, unit, index, target);
                request = held_rocket.is_none();
            } else if w.uses_swbf2() && line_veto(w, controller, unit) {
                request = false;
            }
        }
        prepare_spread(w, &cx.weapons, controller, unit, Some(index));
    }
    let fire = fire_mut(w, controller).unwrap();
    fire.melee_fire_raw = melee_fire_raw;
    fire.rocket_hold = held_rocket;
    let channel = fire.channel;
    let a = index_of(channel).filter(|&i| i < 2).expect("consumeFire: the fire channel's button (0 or 1)");
    let b = index_of(1.0 - channel).filter(|&i| i < 2).expect("consumeFire: the other button (0 or 1)");
    press_button(&mut fire.buttons[a], request);
    press_button(&mut fire.buttons[b], false);
    let (b0, b1) = (fire.buttons[0].count, fire.buttons[1].count);
    if w.unit_has_buttons(unit) {
        w.set_intent_buttons(unit, b0, b1);
    }
    request
}

/// `chargeWeapon(weapon)`.
pub fn charge_weapon(wv: &super::world::WeaponView) -> bool {
    let def = match &wv.levels {
        Some(l) if !l.is_empty() => l[0].clone(),
        _ => wv.def.clone(),
    };
    charge_definition(&def)
}

/// chargeWeapon uses immutable level-zero facts, prepared at class load.
pub fn charge_definition(def:&JsObj)->bool {
    if is_launcher(Some(def)) {
        return false;
    }
    if !(def.get("MaxPressedTime").num() > 0.0) {
        return false;
    }
    is_cannon(Some(def)) || def.get("base").is_str("grenade")
}

/// `chargeRequest`. `hold`: a charge being built is not let go this tick.
fn charge_request<W: World + ?Sized>(w: &mut W, controller: Obj, unit: Obj, index: usize, mut request: bool, now: f64, hold: bool) -> bool {
    let wv = w.weapon(unit,index).expect("arsenal member");
    let kind = w.unit_scalars(unit).kind;
    if request {
        let gravity = weapon_gravity(&wv);
        let last_release = w.ctl(controller).perception.as_ref().unwrap().fire.last_release;
        if gravity == 0.0 || f(last_release + 4.0) <= f(now) {
            if !w.ctl(controller).perception.as_ref().unwrap().fire.charging {
                let most_raw = match wv.limit {
                    Some(l) => l,
                    None => {
                        let level0 = wv.levels.as_ref().and_then(|l| l.first().cloned());
                        let from_level = level0.map(|l| l.get("MaxPressedTime").clone()).unwrap_or_default();
                        if !from_level.is_nullish() {
                            from_level.num()
                        } else {
                            wv.def.get("MaxPressedTime").num()
                        }
                    }
                };
                let most = f(most_raw);
                let mut hold = most;
                if kind == 0.0 && !wv.def.get("base").is_str("repair") {
                    hold = draw_range(w, Gen::A, f(most * 0.25), most);
                }
                let fire = fire_mut(w, controller).unwrap();
                fire.charging = true;
                fire.hold = hold;
            }
        } else {
            request = false;
        }
    }
    let fire = fire_mut(w, controller).unwrap();
    if !fire.charging {
        return false;
    }
    if wv.charging && fire.hold <= f(wv.held) && !hold {
        fire.last_release = now;
        fire.charging = false;
        return false;
    }
    let _ = request;
    true
}

/// `weaponGravity(weapon)`.
fn weapon_gravity(wv: &super::world::WeaponView) -> f64 {
    let o = wv.def.get("ordnance");
    if !o.truthy() {
        return 0.0;
    }
    if matches!(o.get("base").str(), Some("shell" | "grenade" | "sticky" | "haywire" | "beacon")) {
        -1.0
    } else {
        0.0
    }
}

fn swbf2_skill_t(skill: f64) -> f64 {
    let clamped = v8math::min(v8math::max(skill, 1.0), 20.0);
    f(f(clamped - 1.0) / 19.0)
}

fn swbf2_skill_scale(skill: f64) -> f64 {
    f(f(0.1) + f(f(0.8) * swbf2_skill_t(skill)))
}

fn step_swbf2_single_trigger(
    waiting: &mut bool,
    deadline: &mut f64,
    request: bool,
    now: f64,
    skill: f64,
    draw: impl FnOnce(f64, f64) -> f64,
) -> bool {
    if !request {
        *waiting = true;
        *deadline = -1.0;
        return false;
    }
    if !*waiting {
        let inv = v8math::max(0.0, f(1.0 - swbf2_skill_scale(skill)));
        let wait = draw(f(f(0.2) * inv), f(f(2.0) * inv));
        *waiting = true;
        *deadline = f(f(now) + wait);
        return true;
    }
    if f(*deadline) < f(now) {
        *waiting = false;
    }
    false
}

fn swbf2_burst_count(barrage_min: f64, barrage_max: f64, skill: f64, draw: impl FnOnce(f64, f64) -> f64) -> f64 {
    let t = swbf2_skill_t(skill);
    let span = v8math::max(0.0, f(barrage_max - barrage_min));
    let extra = if span > 0.0 { f(draw(0.0, span) * t) } else { 0.0 };
    v8math::max(2.0, v8math::trunc(f(f(barrage_min) + extra)))
}

fn swbf2_burst_delay(barrage_delay: f64, skill: f64) -> f64 {
    f(f(barrage_delay) * f(f(1.6) - swbf2_skill_scale(skill)))
}

/// `semiautoRequest`.
fn semiauto_request<W: World + ?Sized>(w: &mut W, table: &WeaponAiTable, controller: Obj, unit: Obj, index: usize, mut request: bool, now: f64) -> bool {
    let wv = w.weapon(unit,index).expect("arsenal member");
    let sniper = sniper_weapon(table, Some(&wv.def));
    if sniper {
        request = sniper_gate(w, controller, &wv, request, now);
    } else if w.uses_swbf2() {
        let skill = w.team_skill(w.unit_scalars(unit).team);
        let (mut waiting, mut deadline) = {
            let fire = &w.ctl(controller).perception.as_ref().unwrap().fire;
            (fire.single_waiting, fire.single_deadline)
        };
        let emitted = step_swbf2_single_trigger(&mut waiting, &mut deadline, request, now, skill, |lo, hi| {
            if lo == hi { lo } else { draw_range(w, Gen::A, lo, hi) }
        });
        let dst = fire_mut(w, controller).unwrap();
        dst.single_waiting = waiting;
        dst.single_deadline = deadline;
        if emitted && matches!(wv.def.get("base").str(), Some("dispenser" | "remote" | "detonator" | "shield" | "invisibility" | "disguise")) {
            let c = w.ctl_mut(controller);
            c.fire_a = false;
            c.fire_b = false;
        }
        return emitted;
    }
    if !request {
        return false;
    }
    let fire = &w.ctl(controller).perception.as_ref().unwrap().fire;
    let ch = index_of(fire.channel).filter(|&i| i < 2).expect("semiauto: the fire channel's button");
    let count = fire.buttons[ch].count;
    if count > 0.0 {
        return count == 1.0;
    }
    if count == -1.0 {
        if matches!(wv.def.get("base").str(), Some("dispenser" | "remote" | "detonator" | "shield" | "invisibility" | "disguise")) {
            let c = w.ctl_mut(controller);
            c.fire_a = false;
            c.fire_b = false;
        }
        return false;
    }
    true
}

/// `sniperWeapon(weapon)`: TriggerSingle with ZoomMax >= 6.
pub fn sniper_weapon(table: &WeaponAiTable, def: Option<&JsObj>) -> bool {
    match def {
        Some(d) => {
            table.traits(d)&TRAIT_SNIPER!=0
        }
        None => false,
    }
}

/// `sniperGate`.
fn sniper_gate<W: World + ?Sized>(w: &mut W, controller: Obj, wv: &super::world::WeaponView, request: bool, now: f64) -> bool {
    {
        let fire = fire_mut(w, controller).unwrap();
        if fire.sniper_active && f(fire.sniper_deadline) < f(now) {
            fire.sniper_active = false;
        }
    }
    let active = w.ctl(controller).perception.as_ref().unwrap().fire.sniper_active;
    if !active && request && weapon_idle(wv) {
        let d = draw_range(w, Gen::A, 2.0, 3.0);
        let fire = fire_mut(w, controller).unwrap();
        fire.sniper_active = true;
        fire.sniper_deadline = f(f(now) + d);
        return true;
    }
    false
}

/// `weaponIdle(weapon)`.
fn weapon_idle(wv: &super::world::WeaponView) -> bool {
    !wv.reloading && !wv.charging && !wv.busy && !(wv.wait > 1e-6) && !wv.overheated
}

/// `burstRequest`.
fn burst_request<W: World + ?Sized>(w: &mut W, table: &WeaponAiTable, controller: Obj, unit: Obj, index: usize, request: bool, now: f64) -> bool {
    let wv=w.weapon_for_burst(unit,index,request);
    if !request {
        fire_mut(w, controller).unwrap().burst.state = 0.0;
        return false;
    }
    let wv=wv.expect("arsenal member");
    let heat = f(wv.heat);
    let ammo = ammo_count(&wv);
    let a = table.weapon_ai(&wv.def);
    let single = a.trigger_single;
    {
        let b = &mut fire_mut(w, controller).unwrap().burst;
        if b.state == 0.0 {
            b.heat_limit = 0.0;
            b.last_end = -100.0;
            b.saved_ammo = 0.0;
            b.count = 0.0;
            b.state = 1.0;
        }
    }
    let swbf2 = w.uses_swbf2();
    let skill = if swbf2 { w.team_skill(w.unit_scalars(unit).team) } else { 0.0 };
    if fire_mut(w, controller).unwrap().burst.state == 1.0 {
        let count = if single {
            1.0
        } else if swbf2 {
            swbf2_burst_count(a.barrage_min, a.barrage_max, skill, |lo, hi| draw_range(w, Gen::A, lo, hi))
        } else {
            draw_int(w, Gen::A, a.barrage_min, a.barrage_max)
        };
        let b = &mut fire_mut(w, controller).unwrap().burst;
        b.count = count;
        b.state = 2.0;
    }
    let delay = if swbf2 { swbf2_burst_delay(a.barrage_delay, skill) } else { f(a.barrage_delay) };
    let b = &mut fire_mut(w, controller).unwrap().burst;
    if b.state == 2.0 && f(delay + f(b.last_end)) < f(now) {
        let shots = v8math::max(wv.def.get("ShotsPerSalvo").or(1.0), 1.0);
        let salvo_heat = f(f(shots) * f(wv.def.get("HeatPerShot").or(0.0)));
        let mut needed = f(salvo_heat * v8math::ceil(f(b.count / f(shots))));
        if needed >= 1.0 {
            needed = f(0.99);
        }
        if needed < f(1.0 - heat) {
            b.saved_ammo = ammo;
            b.state = 3.0;
            b.heat_limit = f(f(1.0 - (if salvo_heat >= 1.0 { f(0.99) } else { salvo_heat })) - f(0.0001));
        }
    }
    if b.state == 3.0 {
        if heat < b.heat_limit && b.saved_ammo - ammo < b.count {
            return true;
        }
        b.last_end = now;
        b.state = 1.0;
    }
    false
}

// ---------------------------------------------------------------------------
// Fire validation.

/// `validateFire(controller, unit, target, world)`.
pub fn validate_fire<W: World + ?Sized>(w: &mut W, table: &WeaponAiTable, controller: Obj, unit: Obj, target: Obj) -> bool {
    let has_perception = w.ctl(controller).perception.is_some();
    let weapon = selected_weapon(w, unit, Some(controller));
    let (Some(index), true) = (weapon, has_perception) else { return false };
    if resolve(w, w.ctl(controller).target) != Some(target) {
        return false;
    }
    let def = def_at(w, unit, index);
    let (lead, _) = lead_point(w, 0.0, unit, target, Some(&def));
    let point = w.aim_point(target);
    facing_and_range(w, table, controller, unit, &lead, &point)
}

/// `facingAndRange(controller, unit, lead, point)`.
pub fn facing_and_range<W: World + ?Sized>(w: &mut W, table: &WeaponAiTable, controller: Obj, unit: Obj, lead: &Vector3, point: &Vector3) -> bool {
    if !firing_cone(w, table, controller, unit, lead) {
        return false;
    }
    let index = selected_weapon(w, unit, Some(controller)).expect("facingAndRange after firingCone: a weapon");
    let def = def_at(w, unit, index);
    let range = v8math::min(effective_range(table, w.unit_scalars(unit).kind, w.ctl(controller).range_scale, &def), harpoon_reach(&def));
    let origin = w.origin(unit);
    let d2 = length_sq32(f(point.x - origin.x), f(point.y - origin.y), f(point.z - origin.z));
    d2 < f(range * range)
}

/// `harpoonReach(def)`.
pub fn harpoon_reach(def: &JsObj) -> f64 {
    if def.get("ordnance").get("base").is_str("towcable") {
        v8math::max(20.0, def.get("LockOnRange").or(0.0))
    } else {
        f64::INFINITY
    }
}

/// `firingCone(controller, unit, point)`.
pub fn firing_cone<W: World + ?Sized>(w: &mut W, table: &WeaponAiTable, controller: Obj, unit: Obj, point: &Vector3) -> bool {
    let weapon = selected_weapon(w, unit, Some(controller));
    let aimer = w.ctl(controller).perception.as_ref().map(|p| p.aimer.direction);
    let (Some(index), Some(q)) = (weapon, aimer) else { return false };
    let normal = lookup_cos(angle::fire());
    let melee_cos = lookup_cos(angle::melee());
    let origin = w.origin(unit);
    let fwd = w.forward(unit);
    let rx = f(point.x - origin.x);
    let ry = f(point.y - origin.y);
    let rz = f(point.z - origin.z);
    let def = def_at(w, unit, index);
    if sniper_weapon(table, Some(&def)) && w.unit_scalars(unit).kind == 0.0 {
        return perp_sq(rx, ry, rz, &fwd) < 0.0625;
    }
    let n = normalize_or_x(rx, ry, rz);
    let melee = def.get("base").is_str("melee");
    let limit = if melee { melee_cos } else { normal };
    if dot32(fwd.x, fwd.y, fwd.z, n.x, n.y, n.z) <= limit {
        return false;
    }
    let n = normalize_or_x(q.x, q.y, q.z);
    if dot32(n.x, n.y, n.z, fwd.x, fwd.y, fwd.z) <= limit && !melee {
        return false;
    }
    if length_sq32(rx, ry, rz) < 2500.0 {
        return true;
    }
    perp_sq(rx, ry, rz, &fwd) < 400.0
}

/// `perpSq`: |r x d|^2 in float32.
fn perp_sq(rx: f64, ry: f64, rz: f64, d: &Vector3) -> f64 {
    let cx = f(f(ry * f(d.z)) - f(rz * f(d.y)));
    let cy = f(f(rz * f(d.x)) - f(rx * f(d.z)));
    let cz = f(f(rx * f(d.y)) - f(ry * f(d.x)));
    length_sq32(cx, cy, cz)
}

// ---------------------------------------------------------------------------
// Friendly-human protection.

/// `rebuildProtectedHumans(world)`.
pub fn rebuild_protected_humans<W: World + ?Sized>(w: &mut W) {
    let mut humans = w.object_buffer();
    for u in w.living() {
        if w.unit_scalars(u).human {
            humans.push(u);
        }
    }
    if humans.len() >= 9 {
        return;
    }
    for u in w.living() {
        if let Some(c) = w.unit_controller(u) {
            if let Some(p) = w.ctl_mut(c).perception.as_mut() {
                p.fire.protected.clear();
            }
        }
    }
    for human in humans {
        let (position, team, generation) = {
            let h = w.unit(human);
            (h.position, h.team, h.generation)
        };
        let near = w.query(&position, 50.0, QueryFilter::AllyOrNeutral { except: human, team });
        let n = near.len().min(20);
        for &u in near.iter().take(n) {
            if let Some(c) = w.unit_controller(u) {
                if let Some(p) = w.ctl_mut(c).perception.as_mut() {
                    if p.fire.protected.len() < 8 {
                        p.fire.protected.push(Ref { obj: human, generation });
                    }
                }
            }
        }
    }
}

/// `protectedVeto(controller, unit, weapon)`. Enhanced 2005 counts a mounted rocket among the weapons that can hurt.
pub fn protected_veto<W: World + ?Sized>(w: &mut W, controller: Obj, unit: Obj, weapon: Option<usize>, enhanced_swbf2: bool) -> bool {
    if weapon.is_some_and(|i| {
        let def = def_at(w, unit, i);
        matches!(def.get("base").str(), Some("repair" | "dispenser" | "remote" | "detonator" | "invisibility" | "disguise"))
            && !(enhanced_swbf2 && mounted_rocket(w, unit, &def))
    }) {
        return false;
    }
    let protected = match w.ctl(controller).perception.as_ref() {
        Some(p) if !p.fire.protected.is_empty() => p.fire.protected.clone(),
        _ => return false,
    };
    let origin = w.origin(unit);
    let fwd = w.forward(unit);
    for r in protected {
        let Some(human) = resolve(w, Some(r)) else { continue };
        let s = w.sphere(human);
        let rx = f(s.center.x - origin.x);
        let ry = f(s.center.y - origin.y);
        let rz = f(s.center.z - origin.z);
        let cx = f(f(f(fwd.y) * rz) - f(f(fwd.z) * ry));
        let cy = f(f(f(fwd.z) * rx) - f(f(fwd.x) * rz));
        let cz = f(f(f(fwd.x) * ry) - f(f(fwd.y) * rx));
        let radius = f(s.radius);
        if length_sq32(cx, cy, cz) < f(radius * radius) && dot32(fwd.x, fwd.y, fwd.z, rx, ry, rz) > 0.0 {
            return true;
        }
    }
    false
}

/// The 2005 game's line of fire, tested before every bot shot with every
/// weapon: anything on the line from the shooter's eye to its target's aim
/// point but the two of them (terrain, buildings, vehicles, any soldier, a
/// team-mate included) holds the shot. No target, nothing to test.
pub fn line_veto<W: World + ?Sized>(w: &mut W, controller: Obj, unit: Obj) -> bool {
    let Some(target) = resolve(w, w.ctl(controller).target) else { return false };
    let point = w.aim_point(target);
    !super::perception::clear_shot(w, unit, &point, Some(target))
}

// ---------------------------------------------------------------------------
// Spread.

/// `sniperYaw(distanceSq)`.
pub fn sniper_yaw(distance_sq: f64) -> f64 {
    const STEPS: [(f64, f64); 6] = [(400.0, 0.0997), (1600.0, 0.0499), (3600.0, 0.0333), (6400.0, 0.025), (10000.0, 0.02), (14400.0, 0.0167)];
    for (limit, yaw) in STEPS {
        if distance_sq < f(limit) {
            return f(yaw);
        }
    }
    f(0.0143)
}

/// `prepareSpread(controller, unit, weapon)`.
pub fn prepare_spread<W: World + ?Sized>(w: &mut W, table: &WeaponAiTable, controller: Obj, unit: Obj, weapon: Option<usize>) {
    let Some(index) = weapon else { return };
    w.set_weapon_yaw(unit,index,None);
    let def = def_at(w, unit, index);
    if w.unit_scalars(unit).human {return;}
    let traits=table.traits(&def);
    if traits&TRAIT_AUTHORED_YAW!=0 || traits&TRAIT_SNIPER==0 {return;}
    let Some(target) = resolve(w, w.ctl(controller).target) else { return };
    let p = w.unit_scalars(unit).position;
    let q = w.unit_scalars(target).position;
    let d2 = length_sq32(f(p.x - q.x), f(p.y - q.y), f(p.z - q.z));
    let s = w.weapon_settings(unit,index).sniper_scale.unwrap_or(0.0);
    w.set_weapon_yaw(unit,index,Some(f(f(s) * sniper_yaw(d2)) * (180.0 / std::f64::consts::PI)));
}

#[cfg(test)]
mod swbf2_cadence_tests {
    use super::*;

    #[test]
    fn single_trigger_cadence_paces_shots_by_skill_and_emits_single_tick_pulses() {
        let measure_pulses = |skill: f64| {
            let (mut waiting, mut deadline) = (true, -1.0);
            let mut fired = Vec::new();
            for tick in 0..300 {
                let now = tick as f64 / 60.0;
                // Deterministic midpoint of [lo, hi].
                if step_swbf2_single_trigger(&mut waiting, &mut deadline, true, now, skill, |lo, hi| f(0.5 * f(lo + hi))) {
                    fired.push(tick);
                }
            }
            fired
        };
        let low = measure_pulses(4.0);
        let mid = measure_pulses(11.0);
        let high = measure_pulses(17.0);
        assert!(low.len() < mid.len() && mid.len() < high.len(), "higher skill fires faster: low={} mid={} high={}", low.len(), mid.len(), high.len());
        for w in mid.windows(2) {
            assert!(w[1] - w[0] > 1, "each single-trigger shot is separated by its cooldown");
        }
        // Releasing resets the wait so the next sustained request emits on the following tick.
        let (mut waiting, mut deadline) = (true, -1.0);
        assert!(!step_swbf2_single_trigger(&mut waiting, &mut deadline, false, 1.0, 14.0, |lo, _| lo));
        assert!(!step_swbf2_single_trigger(&mut waiting, &mut deadline, true, 1.02, 14.0, |lo, _| lo));
        assert!(step_swbf2_single_trigger(&mut waiting, &mut deadline, true, 1.04, 14.0, |lo, _| lo));
        assert!(!step_swbf2_single_trigger(&mut waiting, &mut deadline, true, 1.05, 14.0, |lo, _| lo));
    }

    #[test]
    fn burst_count_and_delay_scale_with_skill() {
        let low_count = swbf2_burst_count(3.0, 9.0, 4.0, |_, hi| hi);
        let high_count = swbf2_burst_count(3.0, 9.0, 17.0, |_, hi| hi);
        assert!(low_count < high_count, "higher skill fires longer bursts: {low_count} vs {high_count}");
        assert_eq!(swbf2_burst_count(1.0, 1.0, 1.0, |lo, _| lo), 2.0, "minimum burst floor is 2");
        let low_delay = swbf2_burst_delay(2.0, 4.0);
        let high_delay = swbf2_burst_delay(2.0, 17.0);
        assert!(low_delay > high_delay, "higher skill waits less between bursts: {low_delay} vs {high_delay}");
    }

    #[test]
    fn ai_target_flags_and_swbf2_melee_actions_preserve_classic_masks() {
        let table = WeaponAiTable::default();
        let impulse_def = JsObj {
            fields: vec![
                ("base".into(), Js::Str("cannon".into())),
                ("TargetPerson".into(), Js::Str("1".into())),
                ("TargetDroid".into(), Js::Str("1".into())),
                ("AITargetPerson".into(), Js::Str("0".into())),
                ("AITargetDroid".into(), Js::Str("0".into())),
            ],
            def: None,
        };
        let impulse = table.weapon_ai(&impulse_def);
        assert_ne!(impulse.category_mask & 1, 0, "classic mask still permits persons");
        assert_eq!(impulse.ai_category_mask & 1, 0, "AI person flag disables person targeting");
        assert_eq!(impulse.ai_category_mask & 4, 0, "AI droid flag disables droid targeting");

        let thrown_blade = JsObj {
            fields: vec![
                ("base".into(), Js::Str("meleethrow".into())),
                ("MinRange".into(), Js::Str("4".into())),
                ("MaxRange".into(), Js::Str("40".into())),
            ],
            def: None,
        };
        let thrown = table.weapon_ai(&thrown_blade);
        assert_eq!(thrown.swbf2_action, action::MELEE);
        let blade_def = JsObj {
            fields: vec![("base".into(), Js::Str("melee".into()))],
            def: None,
        };
        assert_eq!(table.weapon_ai(&blade_def).swbf2_action, action::MELEE);
    }

    struct TestWeaponWorld {
        swbf2: bool,
        barrel: Option<Vector3>,
        cloaked: Option<Obj>,
        fooled: Option<(Obj, Obj)>,
        throw_reloading: bool,
        line_clear: bool,
        surface: Option<Vector3>,
        blast_body: super::super::world::Sphere,
        rocket_casts: u32,
        now: f64,
        skill: f64,
        lease_count: usize,
        shooter: UnitView,
        target: UnitView,
        nearby: Vec<UnitView>,
        relations: Vec<(f64, f64, f64)>,
        weapons: Vec<super::super::world::WeaponView>,
        selected: Option<usize>,
        ctl: super::super::world::Ctl,
        tick_queries: u32,
    }

    impl Default for TestWeaponWorld {
        fn default() -> Self {
            Self {
                swbf2: false,
                barrel: None,
                cloaked: None,
                fooled: None,
                throw_reloading: false,
                line_clear: true,
                surface: None,
                blast_body: Default::default(),
                rocket_casts: 0,
                now: 1.0,
                skill: 10.0,
                lease_count: 0,
                shooter: UnitView::default(),
                target: UnitView::default(),
                nearby: Vec::new(),
                relations: Vec::new(),
                weapons: Vec::new(),
                selected: None,
                ctl: super::super::world::Ctl { perception: Some(Default::default()), ..Default::default() },
                tick_queries: 0,
            }
        }
    }

    /// The weapon choice once the crowd check it asked for has been answered after the AI phase.
    fn settled_choice(w: &mut TestWeaponWorld, shared: &mut Shared) -> Choice {
        let _ = select_weapon(w, shared, Some(10), 1, Some(2), true);
        let clusters = shared.clusters.clone();
        settle_swbf2_crowds(w, &clusters, false);
        select_weapon(w, shared, Some(10), 1, Some(2), true)
    }

    impl super::super::world::Draws for TestWeaponWorld {
        fn uniform_a(&mut self) -> f64 { 0.5 }
        fn uniform_b(&mut self) -> f64 { 0.5 }
        fn uniform_c(&mut self) -> f64 { 0.5 }
    }

    impl World for TestWeaponWorld {
        fn uses_swbf2(&self) -> bool { self.swbf2 }
        fn cloaked(&self, unit: Obj) -> bool { self.cloaked == Some(unit) }
        fn fooled_by_disguise(&self, observer: Obj, target: Obj) -> bool { self.fooled == Some((observer, target)) }
        fn team_skill(&self, _team: f64) -> f64 { self.skill }
        fn melee_throw_reloading(&self, _unit: Obj) -> bool { self.throw_reloading }
        fn time(&self) -> f64 { self.now }
        fn queries_this_tick(&self) -> u32 { self.tick_queries }
        fn difficulty(&self) -> super::super::world::DifficultyView { Default::default() }
        fn mission_stay_in_turrets(&self) -> bool { false }
        fn mission_no_jet_obstacle_test(&self) -> bool { false }
        fn ai_stay_in_turrets(&mut self) -> bool { false }
        fn unit(&self, u: Obj) -> UnitView {
            if u == self.shooter.obj {
                self.shooter.clone()
            } else if u == self.target.obj {
                self.target.clone()
            } else if let Some(found) = self.nearby.iter().find(|n| n.obj == u) {
                found.clone()
            } else {
                UnitView { obj: u, ..Default::default() }
            }
        }
        fn has_arsenal(&self, _u: Obj) -> bool { true }
        fn weapon_count(&self, _u: Obj) -> usize { self.weapons.len() }
        fn current_weapon(&self, _u: Obj, _channel: f64) -> Option<usize> { self.selected }
        fn weapon(&self, _u: Obj, index: usize) -> Option<super::super::world::WeaponView> { self.weapons.get(index).cloned() }
        fn body_lease_count(&self, _u: Obj) -> usize { self.lease_count }
        fn body_lease(&self, _u: Obj, _index: usize) -> Option<super::super::world::LeaseView> { None }
        fn set_weapon_yaw(&mut self, _u: Obj, index: usize, value: Option<f64>) { self.weapons[index].yaw_spread_override = value; }
        fn weapon_settings(&self, _u: Obj, _index: usize) -> super::super::world::WeaponSettings { unimplemented!() }
        fn edit_weapon<R>(&mut self, _u: Obj, _index: usize, _edit: impl FnOnce(&mut super::super::world::WeaponSettings) -> R) -> R { unimplemented!() }
        fn origin(&mut self, u: Obj) -> Vector3 { self.unit(u).position }
        fn fire_line_start(&mut self, u: Obj) -> Vector3 { self.barrel.unwrap_or_else(|| self.origin(u)) }
        fn forward(&mut self, _u: Obj) -> Vector3 { Vector3 { x: 1.0, y: 0.0, z: 0.0 } }
        fn aim_point(&mut self, u: Obj) -> Vector3 { self.unit(u).position }
        fn sphere(&mut self, _u: Obj) -> super::super::world::Sphere { super::super::world::Sphere { center: Vector3::default(), radius: 1.0 } }
        fn set_intent_buttons(&mut self, _u: Obj, _b0: f64, _b1: f64) {}
        fn set_intent_aim(&mut self, _u: Obj, _aim: Option<Vector3>) {}
        fn arsenal_select(&mut self, _u: Obj, index: usize) -> bool { self.selected = Some(index); true }
        fn use_classic_random(&mut self, _u: Obj) {}
        fn object_buffer(&self) -> crate::ai::owned::scratch::List<Obj> { crate::ai::owned::scratch::List::from(Vec::new()) }
        fn query(&mut self, center: &Vector3, radius: f64, filter: QueryFilter) -> crate::ai::owned::scratch::List<Obj> {
            self.tick_queries += 1;
            let r2 = radius * radius;
            let mut out = Vec::new();
            for u in std::iter::once(&self.shooter).chain(std::iter::once(&self.target)).chain(self.nearby.iter()) {
                if !u.alive { continue; }
                if !filter.keeps(u.obj, u.team, &mut |a, b| if a == b { 1.0 } else { -1.0 }) { continue; }
                let dx = u.position.x - center.x;
                let dy = u.position.y - center.y;
                let dz = u.position.z - center.z;
                if dx * dx + dy * dy + dz * dz <= r2 {
                    out.push(u.obj);
                }
            }
            crate::ai::owned::scratch::List::from(out)
        }
        fn relation(&mut self, a: f64, b: f64) -> f64 {
            if let Some(&(_, _, rel)) = self.relations.iter().find(|&&(x, y, _)| x == a && y == b) {
                return rel;
            }
            if a == b { 1.0 } else { -1.0 }
        }
        fn living(&mut self) -> crate::ai::owned::scratch::List<Obj> { crate::ai::owned::scratch::List::from(vec![self.shooter.obj]) }
        fn los(&mut self, _from: &Vector3, _to: &Vector3, _a: Option<Obj>, _b: Option<Obj>) -> bool { self.line_clear }
        fn rocket_impact(&mut self, _from: &Vector3, to: &Vector3, _unit: Obj, _target: Obj) -> Option<(Vector3, super::super::world::Sphere)> {
            self.rocket_casts += 1;
            self.line_clear.then_some((self.surface.unwrap_or(*to), self.blast_body))
        }
        fn curves_for(&mut self, _team: f64) -> Option<super::super::world::Curves> { None }
        fn character_team(&self, _character: Obj) -> f64 { 1.0 }
        fn fresh_perception(&mut self, _c: Obj) -> super::super::perception::Perception { Default::default() }
        fn ctl(&self, _c: Obj) -> &super::super::world::Ctl { &self.ctl }
        fn ctl_mut(&mut self, _c: Obj) -> &mut super::super::world::Ctl { &mut self.ctl }
        fn agent_controller(&self, _agent: Obj) -> Obj { 10 }
        fn tracker(&mut self, _agent: Obj) -> Option<&mut super::super::perception::TargetTracker> { None }
        fn is_controller(&self, _c: Obj) -> bool { true }
        fn agent_accepts_alert(&mut self, _agent: Obj, _known: bool, _point: &Vector3) -> bool { false }
        fn agent_accepts_hazard(&mut self, _agent: Obj) -> bool { false }
        fn agent_accepts_acoustic(&mut self, _agent: Obj, _source: Obj) -> bool { false }
        fn shared_target(&mut self, _controller: Obj) -> Option<Obj> { None }
        fn has_vehicle_dispatch(&self) -> bool { false }
        fn vehicle_dispatch(&mut self, _shared: &mut Shared, _controller: Obj, _unit: Obj, _target: Obj, _switch_allowed: bool) -> super::super::world::Engagement { Default::default() }
        fn has_mount_reach(&self) -> bool { false }
        fn mount_reach(&mut self, _unit: Obj, _point: &Vector3) -> bool { false }
        fn current_controllable(&mut self, _character: Obj) -> (bool, Option<Obj>) { (false, None) }
        fn character_remote(&self, _character: Obj) -> Option<Obj> { None }
        fn character_unit(&self, _character: Obj) -> Option<Obj> { None }
        fn is_unit(&self, _o: Obj) -> bool { true }
        fn enter_pattern(&mut self, _agent: Obj, _state: f64) {}
        fn exit_pattern(&mut self, _agent: Obj, _state: f64) {}
        fn tick_pattern(&mut self, _agent: Obj, _state: f64, _dt: f64) {}
        fn sidestep(&mut self, _agent: Obj) {}
        fn cover_hints(&mut self, _center: &Vector3, _half: f64) -> crate::ai::owned::scratch::List<super::super::world::HintView> { unimplemented!() }
        fn has_jet_hints(&self) -> bool { false }
        fn jet_hints_excluded(&mut self, _controller: Obj) -> bool { false }
        fn jet_hints_find(&mut self, _controller: Obj) -> Option<Obj> { None }
        fn jet_hints_enter(&mut self, _controller: Obj, _hint: Option<Obj>) {}
        fn jet_hints_exit(&mut self, _controller: Obj, _hint: Option<Obj>) {}
        fn jet_hints_tick(&mut self, _controller: Obj, _hint: Option<Obj>, _dt: f64) -> bool { true }
        fn nav_point_clear(&mut self, _point: &Vector3, _unit: Obj) -> Option<bool> { None }
        fn nav_segment_blocked(&mut self, _from: &Vector3, _to: &Vector3, _unit: Obj) -> Option<bool> { None }
        fn nav_direct_clear(&mut self, _unit: Obj, _point: &Vector3) -> Option<bool> { None }
        fn nav_in_danger_region(&mut self, _unit: Obj) -> Option<bool> { None }
        fn agent_sync(&mut self, _agent: &super::super::agent::CombatAgent) {}
        fn agent_resync(&mut self, _agent: &mut super::super::agent::CombatAgent) {}
        fn interrupts_tick(&mut self, _agent: Obj, _combat: &mut super::super::binding::CombatAi) -> bool { false }
        fn agent_board_policy(&mut self, _agent: Obj, _candidate: Obj) -> bool { false }
        fn has_helper(&self, _agent: Obj) -> bool { false }
        fn helper_arrived(&mut self, _agent: Obj) -> bool { false }
        fn helper_flying(&mut self, _agent: Obj) -> bool { false }
        fn helper_has_follow(&self, _agent: Obj) -> bool { false }
        fn helper_goto(&mut self, _agent: Obj, _point: &Vector3, _mode: Option<super::super::world::GotoMode>) {}
        fn helper_stop(&mut self, _agent: Obj) {}
        fn helper_tick(&mut self, _agent: Obj, _dt: f64) {}
        fn helper_follow(&mut self, _agent: Obj, _target: Obj) {}
        fn helper_terminate(&mut self, _agent: Obj) {}
        fn request_jet(&mut self, _controller: Obj, _vector: &Vector3) {}
        fn emit_vo(&mut self, _unit: Obj, _event: &str, _property: &str) {}
    }

    #[test]
    fn a_2005_bot_holds_a_shot_whose_line_meets_anything_but_its_target() {
        let blaster = Rc::new(JsObj { fields: vec![("base".into(), Js::Str("cannon".into()))], def: None });
        let mut w = TestWeaponWorld {
            swbf2: true,
            line_clear: false,
            shooter: UnitView { obj: 1, alive: true, team: 1.0, generation: 1.0, ..Default::default() },
            target: UnitView { obj: 2, alive: true, team: 2.0, generation: 1.0, position: Vector3 { x: 15.0, y: 0.0, z: 0.0 }, ..Default::default() },
            weapons: vec![super::super::world::WeaponView { def: blaster, clip: 10.0, reserve: 10.0, rounds: Js::Num(10.0), ..Default::default() }],
            selected: Some(0),
            ..Default::default()
        };
        assert!(!line_veto(&mut w, 10, 1), "no target, nothing to test");
        w.ctl.target = Some(Ref { obj: 2, generation: 1.0 });
        assert!(line_veto(&mut w, 10, 1), "something on the line holds the shot");
        w.line_clear = true;
        assert!(!line_veto(&mut w, 10, 1), "a clear line fires");
        w.line_clear = false;
        w.target.alive = false;
        assert!(!line_veto(&mut w, 10, 1), "a dead target is no target");
    }

    #[test]
    fn a_2005_seat_weapon_naming_a_third_channel_takes_the_button_of_its_place() {
        let rocket = Rc::new(JsObj { fields: vec![("base".into(), Js::Str("cannon".into()))], def: None });
        let view = |channel: f64| super::super::world::WeaponView { def: rocket.clone(), channel: Js::Num(channel), clip: 1.0, reserve: 0.0, rounds: Js::Num(1.0), ..Default::default() };
        let mut w = TestWeaponWorld {
            swbf2: true,
            shooter: UnitView { obj: 1, alive: true, team: 1.0, generation: 1.0, ..Default::default() },
            target: UnitView { obj: 2, alive: true, team: 2.0, generation: 1.0, ..Default::default() },
            weapons: vec![view(2.0), view(1.0)],
            selected: Some(0),
            ..Default::default()
        };
        assert!(switch_weapon(&mut w, 10, 1, 0));
        assert_eq!(w.ctl.perception.as_ref().unwrap().fire.channel, 0.0, "a channel beyond the two buttons is its place's");
        assert!(switch_weapon(&mut w, 10, 1, 1));
        assert_eq!(w.ctl.perception.as_ref().unwrap().fire.channel, 1.0);
        // The 2004 rule keeps whatever the content names.
        w.swbf2 = false;
        assert!(switch_weapon(&mut w, 10, 1, 0));
        assert_eq!(w.ctl.perception.as_ref().unwrap().fire.channel, 2.0);
    }

    #[test]
    fn ai_category_mask_defaults_independently_of_target_flags_and_allows_craft_or_buildings() {
        let table = WeaponAiTable::default();
        // Soldier weapon clears TargetVehicle and TargetBuilding without authoring AITarget* keys.
        let blaster = Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("cannon".into())),
                ("TargetVehicle".into(), Js::Str("0".into())),
                ("TargetBuilding".into(), Js::Str("0".into())),
            ],
            def: None,
        });
        let ai = table.weapon_ai(&blaster);
        assert_eq!(ai.category_mask & (8 | 16), 0, "classic mask clears vehicle and building bits");
        assert_eq!(ai.ai_category_mask & (8 | 16), 8 | 16, "2005 AI mask defaults all standard categories on");

        let make_world = |swbf2: bool, def: Rc<JsObj>, target_kind: f64, target_category: f64| TestWeaponWorld {
            swbf2,
            shooter: UnitView { obj: 1, alive: true, team: 1.0, kind: 0.0, generation: 1.0, ..Default::default() },
            target: UnitView {
                obj: 2,
                alive: true,
                team: 2.0,
                kind: target_kind,
                category: Some(target_category),
                generation: 1.0,
                position: Vector3 { x: 15.0, y: 0.0, z: 0.0 },
                ..Default::default()
            },
            weapons: vec![super::super::world::WeaponView { def, clip: 10.0, reserve: 10.0, rounds: Js::Num(10.0), ..Default::default() }],
            selected: Some(0),
            ..Default::default()
        };

        // 2005 bot can aim the blaster at a craft (category 3) and a building (category 4).
        for (kind, cat) in [(5.0, 3.0), (8.0, 4.0)] {
            let mut w2005 = make_world(true, blaster.clone(), kind, cat);
            set_target(&mut w2005, &table, 10, Some(1), Some(2));
            assert_eq!(w2005.ctl.perception.as_ref().unwrap().fire.weapon_target.map(|r| r.obj), Some(2));

            // 2004 bot uses category_mask and refuses both targets.
            let mut w2004 = make_world(false, blaster.clone(), kind, cat);
            set_target(&mut w2004, &table, 10, Some(1), Some(2));
            assert_eq!(w2004.ctl.perception.as_ref().unwrap().fire.weapon_target, None);
        }

        // Explicit AITargetVehicle=0 blocks craft on 2005 while keeping buildings allowed.
        let no_ai_veh = Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("cannon".into())),
                ("TargetVehicle".into(), Js::Str("1".into())),
                ("AITargetVehicle".into(), Js::Str("0".into())),
            ],
            def: None,
        });
        let mut w_craft = make_world(true, no_ai_veh.clone(), 5.0, 3.0);
        set_target(&mut w_craft, &table, 10, Some(1), Some(2));
        assert_eq!(w_craft.ctl.perception.as_ref().unwrap().fire.weapon_target, None);

        let mut w_bldg = make_world(true, no_ai_veh, 8.0, 4.0);
        set_target(&mut w_bldg, &table, 10, Some(1), Some(2));
        assert_eq!(w_bldg.ctl.perception.as_ref().unwrap().fire.weapon_target.map(|r| r.obj), Some(2));
    }

    #[test]
    fn thrown_blade_is_skipped_only_when_reloading_and_switching_is_allowed() {
        let throw_ord = Js::Obj(Rc::new(JsObj {
            fields: vec![("base".into(), Js::Str("bolt".into())), ("Damage".into(), Js::Num(200.0))],
            def: None,
        }));
        let throw_def = Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("meleethrow".into())),
                ("MinRange".into(), Js::Str("4".into())),
                ("MaxRange".into(), Js::Str("40".into())),
                ("ordnance".into(), throw_ord),
            ],
            def: None,
        });
        let rifle_ord = Js::Obj(Rc::new(JsObj {
            fields: vec![("base".into(), Js::Str("bolt".into())), ("Damage".into(), Js::Num(40.0))],
            def: None,
        }));
        let rifle_def = Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("cannon".into())),
                ("MinRange".into(), Js::Str("0".into())),
                ("MaxRange".into(), Js::Str("60".into())),
                ("ordnance".into(), rifle_ord),
            ],
            def: None,
        });
        let mut w = TestWeaponWorld {
            swbf2: true,
            shooter: UnitView { obj: 1, alive: true, team: 1.0, kind: 0.0, generation: 1.0, ..Default::default() },
            target: UnitView {
                obj: 2,
                alive: true,
                team: 2.0,
                kind: 0.0,
                category: Some(0.0),
                generation: 1.0,
                combat_max_health: Js::Num(100.0),
                position: Vector3 { x: 15.0, y: 0.0, z: 0.0 },
                ..Default::default()
            },
            weapons: vec![
                super::super::world::WeaponView { def: throw_def, bottomless: true, rounds: Js::Num(1.0), ..Default::default() },
                super::super::world::WeaponView { def: rifle_def, bottomless: true, rounds: Js::Num(30.0), ..Default::default() },
            ],
            selected: Some(1),
            ..Default::default()
        };
        let mut shared = Shared::default();
        // Ready thrown blade in band wins over the lower-damage rifle.
        let ready = select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true);
        assert_eq!((ready.ok, ready.index, ready.action), (true, Some(0), action::MELEE));
        // While reloading and switching is allowed, selection skips the thrown blade.
        w.throw_reloading = true;
        let switching = select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true);
        assert_eq!((switching.ok, switching.index), (true, Some(1)));
        // When switching is disallowed, a reloading thrown blade is not excluded.
        let no_switch = select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), false);
        assert_eq!((no_switch.ok, no_switch.index), (true, Some(0)));
        // Out of MinRange..MaxRange, the thrown blade is excluded even when ready.
        w.throw_reloading = false;
        w.target.position.x = 2.0;
        let too_close = select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true);
        assert_eq!((too_close.ok, too_close.index), (true, Some(1)));
    }

    #[test]
    fn a_2005_grenade_requires_a_pure_enemy_cluster_or_droideka() {
        let gren_exp = Js::Obj(Rc::new(JsObj {
            fields: vec![
                ("Damage".into(), Js::Num(400.0)),
                ("DamageRadiusInner".into(), Js::Num(3.0)),
                ("DamageRadiusOuter".into(), Js::Num(6.0)),
            ],
            def: None,
        }));
        let gren_ord = Js::Obj(Rc::new(JsObj {
            fields: vec![("base".into(), Js::Str("grenade".into())), ("ExplosionExpire".into(), gren_exp)],
            def: None,
        }));
        let gren_def = Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("grenade".into())),
                ("MinRange".into(), Js::Str("5".into())),
                ("MaxRange".into(), Js::Str("25".into())),
                ("ordnance".into(), gren_ord),
            ],
            def: None,
        });
        let rifle_ord = Js::Obj(Rc::new(JsObj {
            fields: vec![("base".into(), Js::Str("bolt".into())), ("Damage".into(), Js::Num(40.0))],
            def: None,
        }));
        let rifle_def = Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("cannon".into())),
                ("MinRange".into(), Js::Str("0".into())),
                ("MaxRange".into(), Js::Str("60".into())),
                ("ordnance".into(), rifle_ord),
            ],
            def: None,
        });
        let enemy = |obj: Obj, dx: f64| UnitView {
            obj, alive: true, team: 2.0, kind: 0.0, generation: 1.0,
            position: Vector3 { x: 15.0 + dx, y: 0.0, z: 0.0 }, ..Default::default()
        };
        let mut w = TestWeaponWorld {
            swbf2: true,
            now: 1.0,
            skill: 20.0,
            shooter: UnitView { obj: 1, alive: true, team: 1.0, kind: 0.0, generation: 1.0, ..Default::default() },
            target: UnitView {
                obj: 2, alive: true, team: 2.0, kind: 0.0, category: Some(0.0), generation: 1.0,
                combat_max_health: Js::Num(100.0), position: Vector3 { x: 15.0, y: 0.0, z: 0.0 }, ..Default::default()
            },
            weapons: vec![
                super::super::world::WeaponView { def: rifle_def, bottomless: true, rounds: Js::Num(30.0), ..Default::default() },
                super::super::world::WeaponView { def: gren_def, clip: 1.0, reserve: 3.0, rounds: Js::Num(1.0), ..Default::default() },
            ],
            selected: Some(0),
            ..Default::default()
        };
        let mut shared = Shared::default();
        // Lone enemy soldier: grenade rejected, rifle kept.
        let lone = settled_choice(&mut w, &mut shared);
        assert_eq!(lone.index, Some(0));
        // Four other enemies within 9 m, zero friendlies: cluster passes, grenade chosen.
        w.now = 3.0;
        w.nearby = vec![enemy(3, 1.0), enemy(4, 2.0), enemy(5, -1.0), enemy(6, -2.0)];
        let pure = settled_choice(&mut w, &mut shared);
        assert_eq!(pure.index, Some(1));
        // One friendly within 9 m of target vetoes the cluster.
        w.now = 5.0;
        w.nearby.push(UnitView {
            obj: 7, alive: true, team: 1.0, kind: 0.0, generation: 1.0,
            position: Vector3 { x: 16.0, y: 0.0, z: 0.0 }, ..Default::default()
        });
        let mixed = settled_choice(&mut w, &mut shared);
        assert_eq!(mixed.index, Some(0));
        // Droideka target (kind 3.0) allows grenade even without a cluster.
        w.now = 7.0;
        w.nearby.clear();
        w.target.kind = 3.0;
        let deka = select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true);
        assert_eq!(deka.index, Some(1));
        // A soldier with only grenade-class weapons (e.g. spears/rocks) has no earlier in-band weapon
        // and still engages a lone soldier without requiring a cluster.
        w.now = 9.0;
        w.target.kind = 0.0;
        w.weapons.remove(0);
        w.selected = Some(0);
        let grenade_only = settled_choice(&mut w, &mut shared);
        assert_eq!(grenade_only.index, Some(0));
    }

    fn grenade_view() -> super::super::world::WeaponView {
        let exp = Js::Obj(Rc::new(JsObj {
            fields: vec![("Damage".into(), Js::Num(400.0)), ("DamageRadiusInner".into(), Js::Num(3.0)), ("DamageRadiusOuter".into(), Js::Num(6.0))],
            def: None,
        }));
        let ord = Js::Obj(Rc::new(JsObj { fields: vec![("base".into(), Js::Str("grenade".into())), ("ExplosionExpire".into(), exp)], def: None }));
        let def = Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("grenade".into())),
                ("MinRange".into(), Js::Str("5".into())),
                ("MaxRange".into(), Js::Str("25".into())),
                ("ordnance".into(), ord),
            ],
            def: None,
        });
        super::super::world::WeaponView { def, clip: 1.0, reserve: 3.0, rounds: Js::Num(1.0), ..Default::default() }
    }

    fn small_rifle_view(max_range: &str) -> super::super::world::WeaponView {
        let ord = Js::Obj(Rc::new(JsObj { fields: vec![("base".into(), Js::Str("bolt".into())), ("Damage".into(), Js::Num(40.0))], def: None }));
        let def = Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("cannon".into())),
                ("MinRange".into(), Js::Str("0".into())),
                ("MaxRange".into(), Js::Str(max_range.into())),
                ("ordnance".into(), ord),
            ],
            def: None,
        });
        super::super::world::WeaponView { def, clip: 10.0, reserve: 10.0, rounds: Js::Num(10.0), ..Default::default() }
    }

    fn grenade_world(weapons: Vec<super::super::world::WeaponView>, skill: f64) -> TestWeaponWorld {
        let mut w = TestWeaponWorld {
            swbf2: true,
            now: 7.0,
            skill,
            shooter: UnitView { obj: 1, alive: true, team: 1.0, kind: 0.0, generation: 1.0, ..Default::default() },
            target: UnitView {
                obj: 2, alive: true, team: 2.0, kind: 0.0, category: Some(0.0), generation: 1.0,
                combat_max_health: Js::Num(100.0), position: Vector3 { x: 15.0, y: 0.0, z: 0.0 }, ..Default::default()
            },
            weapons,
            selected: Some(0),
            ..Default::default()
        };
        w.ctl.unit = Some(1);
        w
    }

    #[test]
    fn a_disguise_blocks_new_and_retained_targets_only_until_revealed() {
        use super::super::perception::{candidate_of, record_target, valid_target, TargetTracker};
        let mut w = grenade_world(vec![], 10.);
        let mut tracker = TargetTracker::new(10);
        let mut shared = Shared::default();
        assert!(valid_target(&mut w, 1, 2));
        record_target(&mut w, &mut shared, 10, 2, &Vector3::default());
        tracker.reset(&w, Some(2));
        assert_eq!(candidate_of(&w, 10), Some(2));
        w.fooled = Some((1, 2));
        assert!(!valid_target(&mut w, 1, 2));
        assert_eq!(candidate_of(&w, 10), None, "a target seen before the change starts no fight");
        assert!(tracker.select(&mut w));
        assert_eq!(tracker.target(&w), None);
        assert!(!tracker.select(&mut w));
        w.fooled = None;
        assert!(valid_target(&mut w, 1, 2));
        assert!(tracker.select(&mut w));
        assert_eq!(tracker.fresh_target(&w), Some(2));
    }

    #[test]
    fn both_games_choose_a_seat_channel_by_damage_to_the_target() {
        let mut primary = small_rifle_view("100");
        primary.channel = Js::Num(0.);
        let mut secondary = small_rifle_view("100");
        secondary.channel = Js::Num(1.);
        let shell = Js::Obj(Rc::new(JsObj {
            fields: vec![("Damage".into(), Js::Num(100.)), ("PersonScale".into(), Js::Num(0.1))],
            def: None,
        }));
        secondary.def = Rc::new(JsObj {
            fields: vec![("base".into(), Js::Str("cannon".into())), ("ordnance".into(), shell)],
            def: None,
        });
        for swbf2 in [false, true] {
            let mut w = grenade_world(vec![primary.clone(), secondary.clone()], 10.);
            w.swbf2 = swbf2;
            w.shooter.kind = 7.;
            w.shooter.vehicle = Some(3);
            let mut shared = Shared::default();
            for (kind, category, channel) in [(6., 3., 1), (0., 0., 0)] {
                w.target.kind = kind;
                w.target.category = Some(category);
                let choice = select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true);
                assert_eq!(choice.index, Some(channel));
                assert_eq!(w.ctl.perception.as_ref().unwrap().fire.channel, channel as f64);
            }
        }
    }

    #[test]
    fn a_2005_seat_weighs_a_guided_rocket_only_in_enhanced() {
        let droid = Js::Obj(Rc::new(JsObj {
            fields: vec![("GuidedMissile".into(), Js::Num(1.)), ("GuidedMissileDamage".into(), Js::Num(300.))],
            def: None,
        }));
        let mut gun = small_rifle_view("100");
        gun.channel = Js::Num(0.);
        let rocket = super::super::world::WeaponView {
            def: Rc::new(JsObj {
                fields: vec![
                    ("base".into(), Js::Str("remote".into())), ("droid".into(), droid),
                    ("AITargetPerson".into(), Js::Num(0.)), ("MaxRange".into(), Js::Num(60.)),
                ],
                def: None,
            }),
            channel: Js::Num(1.), bottomless: true, ..Default::default()
        };
        let mut w = grenade_world(vec![gun, rocket], 10.);
        w.shooter.kind = 7.;
        w.shooter.vehicle = Some(3);
        w.target.kind = 6.;
        w.target.category = Some(3.);
        let mut shared = Shared::default();
        let choose = |w: &mut TestWeaponWorld, shared: &mut Shared| select_weapon(w, shared, Some(10), 1, Some(2), true).index;
        assert_eq!(choose(&mut w, &mut shared), Some(0), "Classic skips the flyer");
        shared.enhanced_swbf2 = true;
        assert_eq!(choose(&mut w, &mut shared), Some(1));
        assert_eq!(w.ctl.perception.as_ref().unwrap().fire.channel, 1.);
        assert!(!harmless_along_its_line(&w, 10, 1));
        w.target.position.x = 70.;
        assert_eq!(choose(&mut w, &mut shared), Some(0), "the cannon is in range");
        w.target.position.x = 45.;
        w.target.category = Some(0.);
        w.target.kind = 0.;
        assert_eq!(choose(&mut w, &mut shared), Some(0), "the rocket excludes people");
        w.target.category = Some(3.);
        w.target.kind = 6.;
        w.shooter.vehicle = None;
        w.shooter.kind = 0.;
        assert_eq!(choose(&mut w, &mut shared), Some(0), "a soldier on foot");
    }

    #[test]
    fn a_mounted_rocket_waits_for_a_protected_human_only_in_enhanced() {
        let droid = Js::Obj(Rc::new(JsObj { fields: vec![("GuidedMissile".into(), Js::Num(1.))], def: None }));
        let rocket = super::super::world::WeaponView {
            def: Rc::new(JsObj { fields: vec![("base".into(), Js::Str("remote".into())), ("droid".into(), droid)], def: None }),
            ..Default::default()
        };
        let mut w = grenade_world(vec![rocket], 10.);
        w.shooter.vehicle = Some(3);
        w.shooter.position.x = -5.;
        fire_mut(&mut w, 10).unwrap().protected.push(Ref { obj: 2, generation: 1. });
        assert!(!protected_veto(&mut w, 10, 1, Some(0), false), "Classic fires a remote past him");
        assert!(protected_veto(&mut w, 10, 1, Some(0), true));
    }

    #[test]
    fn a_2005_crowd_answer_is_not_spoiled_by_the_2004_target_record() {
        // A fresh crowd of five round the target, no friend of the thrower: the grenade wins as soon as the
        // crowd check is answered, even when the 2004 target record ran on the same target in the same second.
        let mut w = grenade_world(vec![small_rifle_view("60"), grenade_view()], 20.0);
        w.nearby = (3..7).map(|obj| UnitView {
            obj, alive: true, team: 2.0, kind: 0.0, generation: 1.0,
            position: Vector3 { x: 15.0 + (obj as f64 - 4.5), y: 0.0, z: 0.0 }, ..Default::default()
        }).collect();
        let mut shared = Shared::default();
        let at = w.target.position;
        super::super::perception::record_target(&mut w, &mut shared, 10, 2, &at);
        let pick = settled_choice(&mut w, &mut shared);
        assert_eq!(pick.index, Some(1), "the opening crowd is seen");
    }

    #[test]
    fn a_2005_crowd_check_is_answered_after_the_ai_phase_under_the_ticks_query_room() {
        let mut w = grenade_world(vec![small_rifle_view("60"), grenade_view()], 20.0);
        w.nearby = (3..7).map(|obj| UnitView {
            obj, alive: true, team: 2.0, kind: 0.0, generation: 1.0,
            position: Vector3 { x: 15.0 + (obj as f64 - 4.5), y: 0.0, z: 0.0 }, ..Default::default()
        }).collect();
        let mut shared = Shared::default();
        let clusters = shared.clusters.clone();
        // The choice asks (once, however often it is made) and keeps its rifle meanwhile.
        for _ in 0..3 {
            assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0));
        }
        assert_eq!(clusters.borrow().asks.len(), 1);
        // A tick that has made the Classic peak of registry queries answers nothing: the ask waits.
        w.tick_queries = CROWD_QUERY_ROOM;
        settle_swbf2_crowds(&mut w, &clusters, true);
        assert_eq!(clusters.borrow().asks.len(), 1);
        assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0));
        // The next tick has room: answered, and the crowd takes the grenade.
        w.tick_queries = 0;
        settle_swbf2_crowds(&mut w, &clusters, false);
        assert!(clusters.borrow().asks.is_empty());
        assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(1));
    }

    /// An Enhanced 2005 shooter with the given weapons, its controller (10) set up for the end-of-tick checks.
    fn enhanced_grenade_world(weapons: Vec<super::super::world::WeaponView>) -> TestWeaponWorld {
        let mut w = grenade_world(weapons, 20.0);
        w.shooter.controller = Some(10);
        let mut perception = super::super::perception::Perception::default();
        perception.aimer.direction = Vector3 { x: 1.0, y: 0.0, z: 0.0 };
        perception.enhanced = Some(super::super::enhanced::EnhancedAimer::new(super::super::enhanced::profile(2.0), 10.0));
        w.ctl.perception = Some(perception);
        w
    }

    fn infantry_rocket_world(swbf2: bool) -> TestWeaponWorld {
        let explosion = Js::Obj(Rc::new(JsObj {
            fields: vec![
                ("Damage".into(), Js::Num(100.)),
                ("DamageRadiusOuter".into(), Js::Num(if swbf2 { 3. } else { 2. })),
                ("VehicleScale".into(), Js::Num(0.)),
            ],
            def: None,
        }));
        let ordnance = Js::Obj(Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("missile".into())),
                ("Damage".into(), Js::Num(if swbf2 { 500. } else { 300. })),
                ("ExplosionImpact".into(), explosion),
            ],
            def: None,
        }));
        let def = Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("launcher".into())),
                ("AnimationBank".into(), Js::Str("bazooka".into())),
                ("MinRange".into(), Js::Num(if swbf2 { 15. } else { 6. })),
                ("TriggerSingle".into(), Js::Num(1.)),
                ("TargetAll".into(), Js::Num(0.)),
                ("TargetVehicle".into(), Js::Num(1.)),
                ("AITargetPerson".into(), Js::Num(0.)),
                ("AITargetVehicle".into(), Js::Num(1.)),
                ("AITargetBuilding".into(), Js::Num(1.)),
                ("MaxRange".into(), Js::Num(80.)),
                ("ammo".into(), Js::Num(3.)),
                ("ordnance".into(), ordnance),
            ],
            def: None,
        });
        let rocket = super::super::world::WeaponView {
            def, channel: Js::Num(0.), clip: 1., reserve: 2., rounds: Js::Num(1.), ..Default::default()
        };
        let mut rifle = small_rifle_view("60");
        rifle.channel = Js::Num(0.);
        let mut w = enhanced_grenade_world(vec![rifle, rocket]);
        w.swbf2 = swbf2;
        w.target.kind = 2.;
        w.target.position.x = 20.;
        w.target.category = Some(3.);
        w.target.combat_max_health = Js::Num(1200.);
        w.ctl.target = Some(Ref { obj: 2, generation: 1. });
        w
    }

    fn enhanced_weapons(swbf2: bool) -> Shared {
        Shared { enhanced_swbf2: swbf2, enhanced_swbf1: !swbf2, ..Default::default() }
    }

    #[test]
    fn infantry_rocket_outscores_a_large_rifle_magazine_against_armor() {
        for swbf2 in [false, true] {
            let mut w = infantry_rocket_world(swbf2);
            let mut shared = enhanced_weapons(swbf2);
            for kind in [2., 5., 6., 8., 9.] {
                w.target.kind = kind;
                w.target.category = Some(if kind < 8. { 3. } else { 4. });
                w.selected = Some(0);
                let choice = select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), false);
                assert!(choice.in_band);
                if !swbf2 && kind >= 8. {
                    assert_eq!(choice.index, Some(0), "2004 torpedoes do not target buildings");
                    continue;
                }
                assert_eq!(choice.index, Some(1), "swbf2={swbf2}, kind={kind}");
                assert_eq!(w.selected, Some(0), "a scan must not switch");
                let choice = select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true);
                assert_eq!(w.selected, Some(1));
                assert_eq!(choice.action, action::LAUNCHER);
            }
            w.target.kind = 0.;
            w.target.category = Some(0.);
            w.target.position.x = 4.;
            assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0));
        }
    }

    #[test]
    fn infantry_rocket_beats_the_2004_grenade_roll_only_in_enhanced() {
        let mut w = infantry_rocket_world(false);
        let mut grenade = grenade_view();
        grenade.channel = Js::Num(1.);
        let blast = Js::Obj(Rc::new(JsObj {
            fields: vec![("Damage".into(), Js::Num(80.)), ("DamageRadiusInner".into(), Js::Num(3.))],
            def: None,
        }));
        let ord = Js::Obj(Rc::new(JsObj {
            fields: vec![("base".into(), Js::Str("sticky".into())), ("ExplosionExpire".into(), blast)],
            def: None,
        }));
        grenade.def = Rc::new(grenade.def.spread(&JsObj {
            fields: vec![("ordnance".into(), ord), ("ammo".into(), Js::Num(3.))], def: None,
        }));
        w.weapons[0] = w.weapons[1].clone();
        w.weapons[1] = grenade;
        w.target.velocity = Some(Vector3::default());
        w.ctl.roll = 1.;
        assert_eq!(select_weapon(&mut w, &mut Shared::default(), Some(10), 1, Some(2), true).index, Some(0));
        w.ctl.roll = 2.;
        assert_eq!(select_weapon(&mut w, &mut Shared::default(), Some(10), 1, Some(2), true).index, Some(1));
        assert_eq!(select_weapon(&mut w, &mut enhanced_weapons(false), Some(10), 1, Some(2), true).index, Some(0));
    }

    // Single triggers pulse. Advance through the ordinary wait until a press is made or vetoed.
    fn rocket_pulse(w: &mut TestWeaponWorld, shared: &mut Shared) -> Option<RocketHold> {
        for _ in 0..180 {
            w.now += 1. / 60.;
            let fired = consume_fire(w, shared, 10, Some(1));
            let reason = w.ctl.perception.as_ref().unwrap().fire.rocket_hold;
            if fired || reason.is_some() {
                assert_ne!(fired, reason.is_some());
                return reason;
            }
        }
        panic!("no trigger pulse");
    }

    #[test]
    fn infantry_rocket_rechecks_splash_when_a_friend_moves_in_after_selection() {
        for swbf2 in [true, false] {
            let mut w = infantry_rocket_world(swbf2);
            let mut shared = enhanced_weapons(swbf2);
            assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(1));
            w.ctl.fire_b = true;
            w.surface = Some(Vector3::new(15., 0., 0.));
            assert_eq!(rocket_pulse(&mut w, &mut shared), None);
            w.nearby.push(UnitView {
                obj: 3, team: 1., alive: true, position: Vector3::new(15., 0., 1.5), ..Default::default()
            });
            assert_eq!(rocket_pulse(&mut w, &mut shared), Some(RocketHold::Ally));
            assert_eq!(w.selected, Some(1));
            w.nearby[0].position.z = 12.;
            assert_eq!(rocket_pulse(&mut w, &mut shared), None);
        }
    }

    #[test]
    fn infantry_rocket_vetoes_cover_self_blast_stale_target_and_empty_launcher() {
        for swbf2 in [false, true] {
            let mut w = infantry_rocket_world(swbf2);
            let mut shared = enhanced_weapons(swbf2);
            w.selected = Some(1);
            w.ctl.fire_b = true;
            if !swbf2 {
                w.weapons[1].reloading = true;
                assert_eq!(rocket_pulse(&mut w, &mut shared), Some(RocketHold::Busy));
                assert_eq!(w.rocket_casts, 0);
                w.weapons[1].reloading = false;
            }
            w.line_clear = false;
            assert_eq!(rocket_pulse(&mut w, &mut shared), Some(RocketHold::Blocked));
            w.line_clear = true;
            w.surface = Some(Vector3::new(1.9, 0., 0.));
            assert_eq!(rocket_pulse(&mut w, &mut shared), Some(RocketHold::TooClose));
            w.surface = None;
            w.ctl.fire_a = true;
            w.ctl.target = None;
            assert_eq!(rocket_pulse(&mut w, &mut shared), Some(RocketHold::NoTarget));
            w.ctl.target = Some(Ref { obj: 2, generation: 1. });
            (w.weapons[1].clip, w.weapons[1].reserve) = (0., 0.);
            assert_eq!(rocket_pulse(&mut w, &mut shared), Some(RocketHold::Empty));
            assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0));
            w.weapons.pop();
            assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0));
        }
    }

    #[test]
    fn infantry_rocket_self_blast_uses_the_body_and_half_its_radius() {
        use crate::{combat::combat::CombatDefs, gen::{Posture, Soldier, Unit, UnitBody}, store::DefId};
        let unit = Unit {
            class_def: DefId(0), alive: true,
            soldier: UnitBody::Soldier(Soldier { posture: Posture::Stand, ..Default::default() }),
            ..Default::default()
        };
        let model = Js::Arr(Rc::new([0., 1.1, 0., 1.24].map(Js::Num).to_vec()));
        let mut defs = CombatDefs::default();
        defs.set_class(DefId(0), Rc::new(JsObj { fields: vec![("sphere".into(), model)], def: None }));
        for swbf2 in [false, true] {
            let mut w = infantry_rocket_world(swbf2);
            let mut shared = enhanced_weapons(swbf2);
            w.selected = Some(1);
            w.ctl.fire_b = true;
            let (center, radius) = defs.soldier_blast_sphere(&unit, swbf2);
            w.blast_body = super::super::world::Sphere { center, radius };
            let (middle, body_radius, blast): (f64, f64, f64) = if swbf2 { (1.1, 1.24, 3.) } else { (1., 1.4626, 2.) };
            assert_eq!((center.y, radius), (middle, body_radius));
            // A level shot at eye height. Both points are outside the eye-based veto.
            let reach = blast + 0.5 * body_radius;
            let dy = 1.7 - middle;
            let edge = (reach * reach - dy * dy).sqrt();
            w.shooter.position.y = 1.7;
            w.target.position.y = 1.7;
            w.surface = Some(Vector3::new(edge - 0.01, 1.7, 0.));
            assert_eq!(rocket_pulse(&mut w, &mut shared), Some(RocketHold::TooClose));
            w.surface = Some(Vector3::new(edge + 0.01, 1.7, 0.));
            assert_eq!(rocket_pulse(&mut w, &mut shared), None);
        }
    }

    #[test]
    fn infantry_rocket_inside_preferred_range_is_still_a_useful_fallback() {
        for range in [8., 13.] {
            for thermals in [false, true] {
                let mut w = infantry_rocket_world(true);
                let mut shared = enhanced_weapons(true);
                w.target.position.x = range;
                w.target.combat_max_health = Js::Num(40000.);
                w.target.velocity = Some(Vector3::default());
                // A 2005 pistol can scratch the walker but does not pass the utility check.
                let pistol = Js::Obj(Rc::new(JsObj {
                    fields: vec![("base".into(), Js::Str("bolt".into())), ("Damage".into(), Js::Num(45.)), ("VehicleScale".into(), Js::Num(0.1))],
                    def: None,
                }));
                w.weapons[0].def = Rc::new(w.weapons[0].def.spread(&JsObj {
                    fields: vec![("ordnance".into(), pistol)], def: None,
                }));
                w.weapons.swap(0, 1);
                let mut grenade = grenade_view();
                grenade.channel = Js::Num(1.);
                let blast = Js::Obj(Rc::new(JsObj {
                    fields: vec![("Damage".into(), Js::Num(450.)), ("DamageRadiusInner".into(), Js::Num(4.5))],
                    def: None,
                }));
                let thermal = Js::Obj(Rc::new(JsObj {
                    fields: vec![("base".into(), Js::Str("sticky".into())), ("ExplosionExpire".into(), blast)],
                    def: None,
                }));
                grenade.def = Rc::new(grenade.def.spread(&JsObj {
                    fields: vec![("MinRange".into(), Js::Num(12.)), ("ammo".into(), Js::Num(2.)), ("ordnance".into(), thermal)], def: None,
                }));
                if !thermals { (grenade.clip, grenade.reserve) = (0., 0.); }
                w.weapons.push(grenade);
                // At 8 m both explosives are out of band. The stock launcher
                // beats the thermal on damage while the pistol is ineffective.
                assert_eq!(weapon_utility(&mut w, &shared.weapons, 1, 0, 2), (true, 500.));
                assert!(!weapon_utility(&mut w, &shared.weapons, 1, 1, 2).0);
                assert_eq!(weapon_utility(&mut w, &shared.weapons, 1, 2, 2), (true, 450.));
                let choice = select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true);
                if thermals && range == 13. {
                    assert_eq!(choice.index, Some(2), "in-band thermal");
                } else {
                    assert_eq!(choice.index, Some(0), "launcher fallback, range={range} thermals={thermals}");
                    assert!(!choice.in_band);
                    w.ctl.fire_b = true;
                    assert_eq!(rocket_pulse(&mut w, &mut shared), None);
                }
            }
        }
    }

    #[test]
    fn infantry_rocket_battle_owner_enables_the_enhanced_trigger_for_both_games() {
        use crate::{ai::nav::Nav, gen::{AiColdSettings, AiCapacity}};
        for swbf2 in [false, true] {
            let mut world = crate::world::owner::World::new();
            let input = AiColdSettings {
                enhanced: true, tier: 2.,
                capacity: AiCapacity { scopes: 2, registry: 3, characters: 1, controls: 1, ..Default::default() },
                ..Default::default()
            };
            let nav = Nav::empty(Default::default());
            let battle = if swbf2 {
                world.ai.begin_swbf2(nav, &input, &mut world.sim.strings, Default::default())
            } else {
                world.ai.begin(nav, &input, &mut world.sim.strings, Default::default())
            };
            let mut w = infantry_rocket_world(swbf2);
            let ai = &mut battle.combat;
            assert_eq!(select_weapon(&mut w, &mut ai.shared, Some(10), 1, Some(2), true).index, Some(1));
            w.surface = Some(Vector3::new(15., 0., 0.));
            w.nearby.push(UnitView {
                obj: 3, team: 1., alive: true, position: Vector3::new(15., 0., 1.5), ..Default::default()
            });
            let mut held = false;
            for tick in 0..240 {
                w.ctl.fire_b = true;
                w.now = 7. + tick as f64 / 60.;
                ai.consume_fire(&mut w, 10, 1, 1. / 60., false);
                let fire = &w.ctl.perception.as_ref().unwrap().fire;
                assert!(fire.buttons[0].count <= 0.);
                held |= fire.rocket_hold == Some(RocketHold::Ally);
            }
            assert!(held, "a real Enhanced press must reach the rocket check");
            w.nearby.clear();
            assert!((0..180).any(|_| {
                w.ctl.fire_b = true;
                w.now += 1. / 60.;
                ai.consume_fire(&mut w, 10, 1, 1. / 60., false);
                w.ctl.perception.as_ref().unwrap().fire.buttons[0].count > 0.
            }));
        }
    }

    #[test]
    fn infantry_rocket_respects_target_masks_range_and_stronger_weapons() {
        for swbf2 in [false, true] {
            let mut w = infantry_rocket_world(swbf2);
            let mut shared = enhanced_weapons(swbf2);
            w.weapons.swap(0, 1);
            let mut choose = |w: &mut TestWeaponWorld| select_weapon(w, &mut shared, Some(10), 1, Some(2), true).index;
            assert_eq!(choose(&mut w), Some(0), "launcher first in the arsenal");
            w.target.position.x = 5.;
            assert_eq!(choose(&mut w), Some(1), "in-band rifle");
            w.target.position.x = 20.;
            w.shooter.human = true;
            assert_eq!(choose(&mut w), Some(1), "human");
            w.shooter.human = false;
            let flag = if swbf2 { "AITargetVehicle" } else { "TargetVehicle" };
            let def = w.weapons[0].def.clone();
            w.weapons[0].def = Rc::new(def.spread(&JsObj { fields: vec![(flag.into(), Js::Num(0.))], def: None }));
            assert_eq!(choose(&mut w), Some(1), "target mask");
            w.weapons[0].def = def;
            let heavy = Js::Obj(Rc::new(JsObj {
                fields: vec![("base".into(), Js::Str("bolt".into())), ("Damage".into(), Js::Num(600.))],
                def: None,
            }));
            w.weapons[1].def = Rc::new(w.weapons[1].def.spread(&JsObj {
                fields: vec![("ordnance".into(), heavy)], def: None,
            }));
            assert_eq!(choose(&mut w), Some(1), "the rocket does less damage");
        }
    }

    #[test]
    fn infantry_rocket_with_a_blast_wider_than_the_range_leaves_the_rifle_in_hand() {
        for swbf2 in [false, true] {
            let mut w = infantry_rocket_world(swbf2);
            let mut shared = enhanced_weapons(swbf2);
            let def = w.weapons[1].def.clone();
            let blast = Js::Obj(Rc::new(JsObj {
                fields: vec![("Damage".into(), Js::Num(100.)), ("DamageRadiusOuter".into(), Js::Num(30.))], def: None,
            }));
            let Js::Obj(ordnance) = def.get("ordnance") else { panic!("missile") };
            let ordnance = ordnance.spread(&JsObj { fields: vec![("ExplosionImpact".into(), blast)], def: None });
            w.weapons[1].def = Rc::new(def.spread(&JsObj { fields: vec![("ordnance".into(), Js::Obj(Rc::new(ordnance)))], def: None }));
            // At 20 m the trigger would refuse every shot.
            assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0), "swbf2={swbf2}");
            w.target.position.x = 40.;
            assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(1), "swbf2={swbf2}");
        }
    }

    #[test]
    fn infantry_rocket_warm_selection_and_clear_shots_allocate_nothing() {
        use crate::ai::owned::tests::phase::{ALLOCATIONS, COUNTING};
        for swbf2 in [false, true] {
            let mut w = infantry_rocket_world(swbf2);
            let mut shared = enhanced_weapons(swbf2);
            for weapon in &w.weapons {
                shared.prepare_class(&crate::combat::defs::WeaponClass::new(weapon.def.clone()));
            }
            shared.begin(2);
            w.ctl.fire_b = true;
            let mut step = || {
                let choice = select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true);
                choice.index == Some(1) && rocket_pulse(&mut w, &mut shared).is_none()
            };
            assert!(step());
            ALLOCATIONS.set(0);
            COUNTING.set(true);
            let fired = (0..60).all(|_| step());
            COUNTING.set(false);
            assert!(fired);
            assert_eq!(ALLOCATIONS.get(), 0);
        }
    }

    #[test]
    fn infantry_rocket_rules_leave_classic_and_mounted_choices_alone() {
        for swbf2 in [false, true] {
            let mut w = infantry_rocket_world(swbf2);
            let mut shared = Shared::default();
            assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0));
            w.ctl.fire_b = true;
            w.selected = Some(1);
            w.target.position.x = 4.;
            assert_eq!(rocket_pulse(&mut w, &mut shared), None);
            w.target.position.x = 20.;
            w.shooter.kind = 6.;
            let mut shared = enhanced_weapons(swbf2);
            assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0));
        }
    }

    /// Six shooter teams weigh one target with a crowd of another side round it, tick after tick: each team keeps
    /// its own answer and sees the crowd, and once the target is born again no team reads the old life's answer.
    /// (Before, one answer a target, then four: each team's scan overwrote another's, and they never saw it.)
    #[test]
    fn each_shooter_team_keeps_its_own_crowd_answer_about_a_target() {
        let mut w = grenade_world(vec![small_rifle_view("60"), grenade_view()], 20.0);
        w.nearby = (3..7).map(|obj| UnitView {
            obj, alive: true, team: 3.0, kind: 0.0, generation: 1.0,
            position: Vector3 { x: 15.0 + (obj as f64 - 4.5), y: 0.0, z: 0.0 }, ..Default::default()
        }).collect();
        w.target.controller = Some(30);
        let clusters = Shared::default().clusters.clone();
        let teams = [1.0, 4.0, 5.0, 6.0, 7.0, 8.0];
        let mut seen = [0; 6];
        for _ in 0..60 {
            w.now += 1. / 60.;
            let now = w.now;
            for (k, team) in teams.into_iter().enumerate() {
                if swbf2_cluster_valid(&mut w, &clusters, 2, team, now) {
                    seen[k] += 1;
                }
            }
            w.tick_queries = 0;
            settle_swbf2_crowds(&mut w, &clusters, false);
        }
        assert!(seen.iter().all(|&n| n >= 55), "{seen:?}");
        // The target is born again (a controlled soldier keeps its key): no team reads the old life's answer.
        let now = w.now;
        assert!(swbf2_cluster_valid(&mut w, &clusters, 2, 1.0, now));
        w.target.generation = 2.0;
        assert!(!swbf2_cluster_valid(&mut w, &clusters, 2, 1.0, now), "a new life asks afresh");
    }

    /// An Enhanced 2005 soldier whose only weapon that can hurt a droideka is its grenade weighs one it has no answer
    /// about: the grenade is its weapon (taking the target never waits for a check), and the throw is checked at the
    /// trigger. (Before, a target the bot did not yet hold counted as not clear, and a target only a grenade can hurt
    /// was never taken, so it was never checked either.)
    #[test]
    fn a_target_only_a_grenade_can_hurt_is_taken_and_its_throw_checked() {
        let mut w = enhanced_grenade_world(vec![grenade_view()]);
        w.target.kind = 3.0;
        w.target.position.x = 18.0;
        let mut shared = Shared { enhanced_swbf2: true, ..Default::default() };
        assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), false).index, Some(0), "taken");
        let now = w.now;
        assert!(!grenade_throw_held(&mut w, &shared.weapons, 10, 1, 2, now), "checked at the trigger: clear");
        // A friend beside it: the throw is held (a droideka is no soldier: no fallback rule).
        w.nearby = vec![UnitView { obj: 4, alive: true, team: 1.0, kind: 0.0, generation: 1.0, position: Vector3 { x: 18.0, y: 0.0, z: 3.0 }, ..Default::default() }];
        w.now += 1.0;
        let now = w.now;
        assert!(grenade_throw_held(&mut w, &shared.weapons, 10, 1, 2, now), "friend beside the droideka");
    }

    /// An Enhanced 2005 soldier with only grenades weighs two enemy soldiers every tick: both can be taken (taking a
    /// target never waits for a check). (Before, one check per bot: weighing the second soldier threw away the first
    /// one's answer, and neither ever became a target.)
    #[test]
    fn an_enhanced_grenade_soldier_weighing_two_soldiers_gets_an_answer_for_each() {
        let mut w = enhanced_grenade_world(vec![grenade_view()]);
        w.nearby = vec![UnitView {
            obj: 3, alive: true, team: 2.0, kind: 0.0, category: Some(0.0), generation: 1.0,
            combat_max_health: Js::Num(100.0), position: Vector3 { x: 17.0, y: 0.0, z: 0.0 }, ..Default::default()
        }];
        let mut shared = Shared { enhanced_swbf2: true, ..Default::default() };
        let clusters = shared.clusters.clone();
        let mut enhanced = super::super::enhanced::EnhancedCombat::new(2.0);
        let mut taken = [0; 2];
        for _ in 0..6 {
            w.now += 1. / 60.;
            for (k, target) in [2, 3].into_iter().enumerate() {
                if select_weapon(&mut w, &mut shared, Some(10), 1, Some(target), false).index.is_some() {
                    taken[k] += 1;
                }
            }
            w.tick_queries = 0;
            settle_end_of_tick(&mut w, Some(&mut enhanced), &clusters, false);
        }
        assert!(taken[0] >= 4 && taken[1] >= 4, "both soldiers taken once answered: {taken:?}");
    }

    /// A grenade-only soldier weighs five enemy soldiers every tick, its own target last (more than it keeps checks
    /// for): every one can be taken every tick (taking a target never waits for a check), and its throw is never held
    /// waiting for one (it is checked at the trigger). (Before, the first soldiers weighed held every check,
    /// and a soldier weighed after them, though the only one in sight, was never taken.)
    #[test]
    fn a_grenade_soldier_takes_its_target_however_many_soldiers_it_weighs_first() {
        let mut w = enhanced_grenade_world(vec![grenade_view()]);
        w.nearby = (3..7).map(|obj| UnitView {
            obj, alive: true, team: 2.0, kind: 0.0, category: Some(0.0), generation: 1.0,
            combat_max_health: Js::Num(100.0), position: Vector3 { x: 12.0 + obj as f64, y: 0.0, z: 0.0 }, ..Default::default()
        }).collect();
        w.ctl.target = Some(Ref { obj: 6, generation: 1.0 });
        let mut shared = Shared { enhanced_swbf2: true, ..Default::default() };
        let clusters = shared.clusters.clone();
        let mut enhanced = super::super::enhanced::EnhancedCombat::new(2.0);
        for tick in 0..6 {
            w.now += 1. / 60.;
            for target in [2, 3, 4, 5, 6] {
                assert!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(target), false).index.is_some(), "{target} at {tick}");
            }
            let now = w.now;
            assert!(!grenade_throw_held(&mut w, &shared.weapons, 10, 1, 6, now), "the throw is checked, never held waiting (tick {tick})");
            w.tick_queries = 0;
            settle_end_of_tick(&mut w, Some(&mut enhanced), &clusters, false);
        }
    }

    /// The trigger keeps the grenade rule between weapon choices: with no fresh answer the throw is checked at once
    /// (never held waiting), and a soldier does not throw when a friend stands beside the target and a rifle is at
    /// hand, nor within its own blast.
    #[test]
    fn an_enhanced_soldier_holds_a_grenade_throw_until_its_friend_check_clears_it() {
        let mut w = enhanced_grenade_world(vec![small_rifle_view("60"), grenade_view()]);
        w.selected = Some(1);
        let shared = Shared::default();
        let (table, clusters) = (&shared.weapons, shared.clusters.clone());
        let mut enhanced = super::super::enhanced::EnhancedCombat::new(2.0);
        let now = w.now;
        // No answer yet: the throw about to be made is checked at once, and it is clear.
        assert!(!grenade_throw_held(&mut w, table, 10, 1, 2, now), "checked now, clear");
        settle_end_of_tick(&mut w, Some(&mut enhanced), &clusters, false);
        assert!(!grenade_throw_held(&mut w, table, 10, 1, 2, now), "clear");
        // The target comes within the thrower's own blast: held while the rifle can take it.
        w.target.position.x = 6.0;
        assert!(grenade_throw_held(&mut w, table, 10, 1, 2, now), "too near");
        w.target.position.x = 15.0;
        // A friend three metres beside the target, a fresh check: held.
        w.nearby = vec![UnitView { obj: 4, alive: true, team: 1.0, kind: 0.0, generation: 1.0, position: Vector3 { x: 15.0, y: 0.0, z: 3.0 }, ..Default::default() }];
        w.now += 1.0;
        let now = w.now;
        assert!(grenade_throw_held(&mut w, table, 10, 1, 2, now), "checked now: friend beside the target");
        settle_end_of_tick(&mut w, Some(&mut enhanced), &clusters, false);
        assert!(grenade_throw_held(&mut w, table, 10, 1, 2, now), "friend beside the target");
        // With only grenades the soldier still throws (the weapon choice's rule).
        w.weapons = vec![grenade_view()];
        w.selected = Some(0);
        assert!(!grenade_throw_held(&mut w, table, 10, 1, 2, now), "grenades only");
    }

    #[test]
    fn a_2005_crowd_check_that_waited_is_answered_in_a_tick_without_room() {
        let mut w = grenade_world(vec![small_rifle_view("60"), grenade_view()], 20.0);
        w.nearby = (3..7).map(|obj| UnitView {
            obj, alive: true, team: 2.0, kind: 0.0, generation: 1.0,
            position: Vector3 { x: 15.0 + (obj as f64 - 4.5), y: 0.0, z: 0.0 }, ..Default::default()
        }).collect();
        let mut shared = Shared::default();
        let clusters = shared.clusters.clone();
        assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0));
        // Every tick full before the checks (Hard, or many players moving): the ask waits a quarter second, then is
        // answered past the room.
        w.tick_queries = CROWD_QUERY_ROOM + 10;
        for _ in 0..14 {
            w.now += 1. / 60.;
            settle_swbf2_crowds(&mut w, &clusters, true);
            assert_eq!(clusters.borrow().asks.len(), 1);
        }
        w.now += 2. / 60.;
        settle_swbf2_crowds(&mut w, &clusters, true);
        assert!(clusters.borrow().asks.is_empty());
        assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(1));
    }

    #[test]
    fn the_2005_grenade_rule_holds_for_every_way_a_grenade_is_chosen() {
        let mut shared = Shared::default();
        // The primary out of its band (reach 10 m, target at 15 m): no grenade at a lone soldier.
        let mut w = grenade_world(vec![small_rifle_view("10"), grenade_view()], 20.0);
        assert_ne!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(1), "primary out of band");
        // The grenade earlier in the arsenal than the rifle: no grenade at a lone soldier.
        let mut w = grenade_world(vec![grenade_view(), small_rifle_view("60")], 20.0);
        assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(1), "arsenal order");
        // A droideka with the skill roll failing: the game leaves the ordinary choice standing (only a soldier
        // target clears it), so the grenade, scoring higher than this small rifle, is still taken.
        let mut w = grenade_world(vec![small_rifle_view("60"), grenade_view()], 1.0);
        w.target.kind = 3.0;
        assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(1), "droideka roll");
        // A unit carrying only grenades still acts against a lone soldier.
        let mut w = grenade_world(vec![grenade_view()], 20.0);
        assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0), "grenades only");
    }

    #[test]
    fn an_enhanced_2005_soldier_with_only_grenades_still_throws_when_the_friend_check_refuses() {
        let mut shared = Shared { enhanced_swbf2: true, ..Default::default() };
        // No friend-check answer yet (an Ewok's spears and rocks are grenades): still its weapon.
        let mut w = grenade_world(vec![grenade_view()], 20.0);
        assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0), "unanswered");
        // The enemy inside the thrower's own blast distance.
        let mut w = grenade_world(vec![grenade_view()], 20.0);
        w.target.position.x = 6.0;
        assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0), "close enemy");
        // With a rifle that can reach, the refused grenade is not the choice.
        let mut w = grenade_world(vec![small_rifle_view("60"), grenade_view()], 20.0);
        assert_eq!(select_weapon(&mut w, &mut shared, Some(10), 1, Some(2), true).index, Some(0), "rifle beside");
    }

    #[test]
    fn vehicle_weapon_respects_2005_ai_category_mask_against_infantry_and_allows_craft_or_droidekas() {
        let mortar_ord = Js::Obj(Rc::new(JsObj {
            fields: vec![("base".into(), Js::Str("shell".into())), ("Damage".into(), Js::Num(1500.0))],
            def: None,
        }));
        let cannon_ord = Js::Obj(Rc::new(JsObj {
            fields: vec![("base".into(), Js::Str("bolt".into())), ("Damage".into(), Js::Num(350.0))],
            def: None,
        }));
        let mortar_def = Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("cannon".into())),
                ("MaxRange".into(), Js::Str("160".into())),
                ("AITargetPerson".into(), Js::Str("0".into())),
                ("AITargetAnimal".into(), Js::Str("0".into())),
                ("AITargetDroid".into(), Js::Str("0".into())),
                ("ordnance".into(), mortar_ord),
            ],
            def: None,
        });
        let cannon_def = Rc::new(JsObj {
            fields: vec![
                ("base".into(), Js::Str("cannon".into())),
                ("MaxRange".into(), Js::Str("160".into())),
                ("ordnance".into(), cannon_ord),
            ],
            def: None,
        });
        let make = |swbf2: bool, target_kind: f64, category: f64| TestWeaponWorld {
            swbf2,
            now: 10.0,
            shooter: UnitView { obj: 1, alive: true, team: 2.0, kind: 6.0, generation: 1.0, ..Default::default() },
            target: UnitView {
                obj: 2,
                alive: true,
                team: 1.0,
                kind: target_kind,
                category: Some(category),
                generation: 1.0,
                combat_max_health: Js::Num(400.0),
                position: Vector3 { x: 40.0, y: 0.0, z: 0.0 },
                ..Default::default()
            },
            weapons: vec![
                super::super::world::WeaponView { def: mortar_def.clone(), bottomless: true, rounds: Js::Num(4.0), ..Default::default() },
                super::super::world::WeaponView { def: cannon_def.clone(), bottomless: true, rounds: Js::Num(20.0), ..Default::default() },
            ],
            selected: Some(1),
            ..Default::default()
        };
        let mut shared = Shared::default();
        // 2005 hover skips anti-vehicle mortar against a soldier and picks the cannon.
        let mut w_soldier = make(true, 0.0, 0.0);
        assert_eq!(select_weapon(&mut w_soldier, &mut shared, Some(10), 1, Some(2), true).index, Some(1));
        // Against another vehicle, building, or droideka, the mortar is eligible and wins on damage.
        let mut w_vehicle = make(true, 6.0, 3.0);
        assert_eq!(select_weapon(&mut w_vehicle, &mut shared, Some(10), 1, Some(2), true).index, Some(0));
        let mut w_building = make(true, 9.0, 4.0);
        assert_eq!(select_weapon(&mut w_building, &mut shared, Some(10), 1, Some(2), true).index, Some(0));
        let mut w_droideka = make(true, 3.0, 2.0);
        assert_eq!(select_weapon(&mut w_droideka, &mut shared, Some(10), 1, Some(2), true).index, Some(0));
    }

    #[test]
    fn bots_hear_a_gunner_in_a_seat_but_cannot_track_a_cloaked_spy_by_sound() {
        use super::super::perception::broadcast_acoustic;
        let mut w = grenade_world(vec![small_rifle_view("60")], 20.);
        w.weapons[0].busy = true;
        w.shooter.targetable_false = true;
        w.shooter.seat = Some(Default::default());
        w.target.controller = Some(4);
        w.ctl.unit = Some(2);
        assert_eq!(broadcast_acoustic(&mut w, 1), 1.);
        assert_eq!(w.ctl.acoustic.len(), 1);

        w.shooter.seat = None;
        w.cloaked = Some(1);
        assert_eq!(broadcast_acoustic(&mut w, 1), 0.);
    }

    #[test]
    fn a_friend_above_the_pivot_can_still_be_in_the_barrels_line_of_fire() {
        let mut w = grenade_world(vec![small_rifle_view("60")], 20.);
        w.ctl.perception.as_mut().unwrap().aimer.direction = Vector3::new(1., 0., 0.);
        w.nearby.push(UnitView {
            obj: 3, alive: true, team: 1., kind: 0., generation: 1.,
            position: Vector3::new(12., 1.2, 0.), ..Default::default()
        });
        assert!(!crate::ai::combat::enhanced::friend_in_line_of_fire(&mut w, 10, 1, Some(2)));
        w.barrel = Some(Vector3::new(0., 1.2, 0.));
        assert!(crate::ai::combat::enhanced::friend_in_line_of_fire(&mut w, 10, 1, Some(2)));
    }

    #[test]
    fn a_cloaked_ally_is_still_in_the_line_of_fire_and_the_blast_radius() {
        let mut w = grenade_world(vec![small_rifle_view("60"), grenade_view()], 20.);
        w.ctl.perception.as_mut().unwrap().aimer.direction = Vector3::new(1., 0., 0.);
        w.nearby.push(UnitView {
            obj: 3, alive: true, team: 1., kind: 0., generation: 1., targetable_false: true,
            position: Vector3::new(12., 0., 0.), ..Default::default()
        });
        assert!(!grenade_endangers_friends(&mut w, 1, 2), "enclosed crew");
        assert!(!crate::ai::combat::enhanced::friend_in_line_of_fire(&mut w, 10, 1, Some(2)));
        w.cloaked = Some(3);
        assert!(grenade_endangers_friends(&mut w, 1, 2));
        assert!(crate::ai::combat::enhanced::friend_in_line_of_fire(&mut w, 10, 1, Some(2)));
    }

    #[test]
    fn the_2005_grenade_crowd_skips_seated_crew_and_protects_mutual_friend_or_neutral_locals() {
        let mut shared = Shared::default();
        // 1. Four enclosed vehicle crew (targetable_false) near a lone enemy soldier do not form a crowd.
        let mut w = grenade_world(vec![small_rifle_view("60"), grenade_view()], 20.0);
        w.nearby = (3..7)
            .map(|obj| UnitView {
                obj,
                alive: true,
                targetable_false: true,
                team: 2.0,
                kind: 0.0,
                generation: 1.0,
                position: Vector3 { x: 15.0 + (obj as f64 - 4.5), y: 0.0, z: 0.0 },
                ..Default::default()
            })
            .collect();
        assert_eq!(
            settled_choice(&mut w, &mut shared).index,
            Some(0),
            "enclosed seated vehicle crew must not count as exposed soldiers in a grenade crowd"
        );

        // 2. Mutual-friend locals (team 3 friendly to both 1 and 2, like Mos Eisley Jawas) neither
        // count as grenade targets nor allow a throw when standing next to four real enemies.
        w.now = 10.0;
        w.relations = vec![(1.0, 3.0, 1.0), (2.0, 3.0, 1.0)];
        w.nearby = (3..7)
            .map(|obj| UnitView {
                obj,
                alive: true,
                team: 3.0,
                kind: 0.0,
                generation: 1.0,
                position: Vector3 { x: 15.0 + (obj as f64 - 4.5), y: 0.0, z: 0.0 },
                ..Default::default()
            })
            .collect();
        assert_eq!(
            settled_choice(&mut w, &mut shared).index,
            Some(0),
            "mutual-friend locals must not trigger grenades"
        );
        w.now = 12.0;
        w.nearby = (3..7)
            .map(|obj| UnitView {
                obj,
                alive: true,
                team: 2.0,
                kind: 0.0,
                generation: 1.0,
                position: Vector3 { x: 15.0 + (obj as f64 - 4.5), y: 0.0, z: 0.0 },
                ..Default::default()
            })
            .collect();
        w.nearby.push(UnitView {
            obj: 7,
            alive: true,
            team: 3.0,
            kind: 0.0,
            generation: 1.0,
            position: Vector3 { x: 16.0, y: 0.0, z: 0.0 },
            ..Default::default()
        });
        assert_eq!(
            settled_choice(&mut w, &mut shared).index,
            Some(0),
            "a mutual-friend local inside the blast zone must veto the grenade"
        );

        // 3. Pure neutral locals (relation 0) must not inflate the enemy count.
        w.now = 14.0;
        w.relations = vec![(1.0, 4.0, 0.0), (2.0, 4.0, 0.0)];
        w.nearby = (3..7)
            .map(|obj| UnitView {
                obj,
                alive: true,
                team: 4.0,
                kind: 0.0,
                generation: 1.0,
                position: Vector3 { x: 15.0 + (obj as f64 - 4.5), y: 0.0, z: 0.0 },
                ..Default::default()
            })
            .collect();
        assert_eq!(
            settled_choice(&mut w, &mut shared).index,
            Some(0),
            "neutral locals must not inflate the grenade crowd"
        );

        // 4. Asymmetric locals (team 3 allied with team 1, hostile to team 2): team 2 sees them as
        // valid enemy crowd members around a team 1 soldier.
        w.now = 16.0;
        w.shooter.team = 2.0;
        w.target.team = 1.0;
        w.relations = vec![(1.0, 3.0, 1.0), (2.0, 3.0, -1.0)];
        w.nearby = (3..7)
            .map(|obj| UnitView {
                obj,
                alive: true,
                team: 3.0,
                kind: 0.0,
                generation: 1.0,
                position: Vector3 { x: 15.0 + (obj as f64 - 4.5), y: 0.0, z: 0.0 },
                ..Default::default()
            })
            .collect();
        assert_eq!(
            settled_choice(&mut w, &mut shared).index,
            Some(1),
            "enemies allied with the target still count as a valid grenade crowd"
        );
    }
}
