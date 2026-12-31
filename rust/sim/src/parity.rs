//! The numbers a set-up battle plays by, read back from the live world for the
//! parity harness (`bfe-parity`), which sets each beside the value the
//! player's own game data states.
//!
//! A value here is the number the consuming code works with: the definition's
//! field read with the rule its consumer applies (`x || d`, `x ?? d`, a
//! clamp), so a field the content leaves out shows the default that code
//! falls back to, and an authored zero that the consumer reads as "unset"
//! shows the number that replaces it. Each row names that rule. Reading
//! changes nothing in the world; [`spawn_classes`] gives classes a body,
//! and a harness calls it only on its own world.

use crate::combat::defs::{Js, WeaponBase, K};
use jsrt::conv::{js_floor, js_max};
use crate::gen::UnitBody;
use crate::ordnance::defs::{Field, SCALE_FIELDS};
use crate::world::owner::World;
use std::collections::BTreeMap;

/// One number the live world uses, keyed the way the game data names it.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveValue {
    /// "weapon", "melee", "ordnance", "explosion", "soldier", "movement", "vehicle", "post", "team".
    pub area: &'static str,
    /// The class, post or team the number belongs to (class names lowercase).
    pub subject: String,
    /// The game data key the number implements.
    pub key: String,
    pub value: f64,
    /// How the consuming code reads the field.
    pub rule: &'static str,
}

fn text(world: &World, id: crate::store::StrId) -> String {
    String::from_utf16_lossy(world.sim.strings.units(id))
}

fn push(out: &mut Vec<LiveValue>, area: &'static str, subject: &str, key: &str, value: f64, rule: &'static str) {
    out.push(LiveValue { area, subject: subject.to_ascii_lowercase(), key: key.into(), value, rule });
}

/// A weapon field and how combat reads it (`combat/weapons.rs`, `combat/combat.rs`).
type WeaponRead = (K, &'static str, fn(&Js) -> f64, &'static str);

const WEAPON_READS: [WeaponRead; 31] = [
    (K::RoundsPerClip, "RoundsPerClip", |v| v.num(), "as given"),
    (K::Ammo, "ammo", |v| v.num(), "as given"),
    (K::ReloadTime, "ReloadTime", |v| js_max(v.num(), 0.01), "max(x, 0.01)"),
    (K::ShotDelay, "ShotDelay", |v| v.or(0.0), "x || 0"),
    (K::SalvoCount, "SalvoCount", |v| js_max(1.0, js_floor(v.or(1.0))), "max(1, floor(x || 1))"),
    (K::SalvoDelay, "SalvoDelay", |v| js_max(0.0, v.or(0.0)), "max(0, x || 0)"),
    (K::InitialSalvoDelay, "InitialSalvoDelay", |v| js_max(0.0, v.or(0.0)), "max(0, x || 0)"),
    (K::ShotsPerSalvo, "ShotsPerSalvo", |v| js_max(v.or(1.0), 1.0), "max(x || 1, 1)"),
    (K::YawSpread, "YawSpread", |v| v.or(0.0), "x || 0"),
    (K::PitchSpread, "PitchSpread", |v| v.or(0.0), "x || 0"),
    (K::StandStillSpread, "StandStillSpread", |v| v.nn(0.0), "x ?? 0"),
    (K::StandMoveSpread, "StandMoveSpread", |v| v.nn(0.0), "x ?? 0"),
    (K::CrouchStillSpread, "CrouchStillSpread", |v| v.nn(0.0), "x ?? 0"),
    (K::CrouchMoveSpread, "CrouchMoveSpread", |v| v.nn(0.0), "x ?? 0"),
    (K::ProneStillSpread, "ProneStillSpread", |v| v.nn(0.0), "x ?? 0"),
    (K::ProneMoveSpread, "ProneMoveSpread", |v| v.nn(0.0), "x ?? 0"),
    (K::SpreadPerShot, "SpreadPerShot", |v| v.or(0.0), "x || 0"),
    (K::SpreadLimit, "SpreadLimit", |v| v.nn(f64::INFINITY), "x ?? no limit"),
    (K::SpreadRecoverRate, "SpreadRecoverRate", |v| v.or(0.0), "x || 0"),
    (K::SpreadThreshold, "SpreadThreshold", |v| v.or(0.0), "x || 0"),
    (K::HeatPerShot, "HeatPerShot", |v| v.or(0.0), "x || 0"),
    (K::HeatRecoverRate, "HeatRecoverRate", |v| v.or(0.0), "x || 0"),
    (K::HeatThreshold, "HeatThreshold", |v| v.nn(1.0), "x ?? 1"),
    (K::MaxPressedTime, "MaxPressedTime", |v| v.or(0.0), "x || 0"),
    (K::LockTime, "LockTime", |v| v.num(), "as given"),
    (K::LockOnRange, "LockOnRange", |v| v.or(0.0), "x || 0"),
    (K::ShotElevate, "ShotElevate", |v| if v.truthy() { v.num() } else { 0.0 }, "x when truthy, else 0"),
    (K::ZoomMin, "ZoomMin", |v| v.or(1.0), "x || 1"),
    (K::KickStrength, "KickStrength", |v| if v.truthy() { v.num() } else { 0.0 }, "x when truthy, else 0"),
    (K::KickBuildup, "KickBuildup", |v| v.or(2.0), "x || 2"),
    (K::TriggerSingle, "TriggerSingle", |v| if v.num() > 0.0 { 1.0 } else { 0.0 }, "x > 0"),
];

/// Thrown weapons read their throw from the weapon (`combat/combat.rs` throw).
const THROW_READS: [WeaponRead; 3] = [
    (K::Velocity, "Velocity", |v| v.nn(10.0), "x ?? 10"),
    (K::MaxStrength, "MaxStrength", |v| v.nn(1.0), "x ?? 1"),
    (K::MinStrength, "MinStrength", |v| v.nn(0.3), "x ?? 0.3"),
];

/// The flight an ordnance base gets (`ordnance/mod.rs` fire dispatch).
fn flight(base: &Field, def: &crate::ordnance::defs::OrdnanceDef) -> [(&'static str, f64, &'static str); 3] {
    let straight = ("Gravity", 0.0, "flies straight");
    if base.is("beam") {
        [("LifeSpan", js_max(0.01, def.life_span.or(0.4)), "max(0.01, x || 0.4)"), straight, ("Velocity", f64::NAN, "instant")]
    } else if base.is("sticky") || base.is("grenade") {
        [("Velocity", def.velocity.num(), "as given"), ("Gravity", def.gravity.or_nullish(1.0), "x ?? 1"), ("LifeSpan", def.life_span.or(0.0), "x || 0")]
    } else if base.is("bullet") {
        [("Velocity", def.velocity.or_nullish(150.0), "x ?? 150"), ("LifeSpan", def.life_span.or_nullish(2.0), "x ?? 2"), straight]
    } else if base.is("missile") {
        [("Velocity", def.velocity.or_nullish(35.0), "x ?? 35"), ("LifeSpan", def.life_span.or_nullish(3.0), "x ?? 3"), straight]
    } else if base.is("shell") {
        [("Velocity", def.velocity.or_nullish(35.0), "x ?? 35"), ("LifeSpan", def.life_span.or_nullish(3.0), "x ?? 3"), ("Gravity", def.gravity.or_nullish(1.0), "x ?? 1")]
    } else if base.is("fatray") {
        [("Velocity", def.velocity.or_nullish(100.0), "x ?? 100"), ("LifeSpan", def.life_span.or_nullish(0.45), "x ?? 0.45"), straight]
    } else {
        [("Velocity", def.velocity.num(), "as given"), ("LifeSpan", def.life_span.num(), "as given"), straight]
    }
}

const HIT_SCALES: [&str; 5] = SCALE_FIELDS;

/// The rule of a row for a field the simulation reads nowhere.
pub const UNREAD: &str = "read nowhere";

/// Gives each named class that has no unit yet one body, so its unit numbers
/// can be read. For a harness's own world only: it changes the battle.
/// Returns the names the battle could not give a body (classes it does not
/// load).
pub fn spawn_classes(world: &mut World, names: &[String]) -> Vec<String> {
    let mut have: Vec<String> = world.sim.store.unit.iter().map(|(_, u)| text(world, u.class_name).to_ascii_lowercase()).collect();
    let mut refused = Vec::new();
    for name in names {
        if have.iter().any(|h| h.eq_ignore_ascii_case(name)) {
            continue;
        }
        let id = world.sim.strings.intern_str(name);
        if world.acquire_spawn_body(id).is_some() {
            have.push(name.to_ascii_lowercase());
        } else {
            refused.push(name.clone());
        }
    }
    refused
}

/// Every number the battle's weapons, rounds, blasts, units, vehicles, seats,
/// turrets, pads, posts and teams use, in a stable order (by area, then subject,
/// then key).
pub fn live(world: &mut World) -> Vec<LiveValue> {
    let mut out = Vec::new();
    weapons(world, &mut out);
    melee(world, &mut out);
    units(world, &mut out);
    vehicles(world, &mut out);
    space(world, &mut out);
    ground_turrets(world, &mut out);
    turrets(world, &mut out);
    pads(world, &mut out);
    posts(world, &mut out);
    teams(world, &mut out);
    out.sort_by(|a, b| (a.area, &a.subject, &a.key).cmp(&(b.area, &b.subject, &b.key)));
    out.dedup_by(|a, b| a.area == b.area && a.subject == b.subject && a.key == b.key);
    out
}

fn weapons(world: &mut World, out: &mut Vec<LiveValue>) {
    let swbf2 = world.movement.family() == bfe_family::GameFamily::Swbf2;
    let defs = crate::combat::module::defs_in(&mut world.combat);
    let tables = crate::units::f3::parity_tables_in(&world.units);
    let mut explosions: BTreeMap<String, crate::store::DefId> = BTreeMap::new();
    for (index, class) in defs.weapons.classes.iter().enumerate() {
        let Some(class) = class else { continue };
        let level = class.base();
        let Some(name) = level.field("class").str().map(str::to_ascii_lowercase) else { continue };
        if matches!(level.kind, WeaponBase::Melee) {
            continue;
        }
        for (k, key, read, rule) in WEAPON_READS.iter() {
            if swbf2 && *key == "KickBuildup" && !level.get(K::KickStrength).truthy() {
                continue;
            }
            push(out, "weapon", &name, key, read(level.get(*k)), rule);
        }
        if swbf2 {
            for (tier, charge) in class.levels.iter().enumerate().skip(1) {
                let key = format!("ShotsPerSalvo charge {tier}");
                push(out, "weapon", &name, &key, js_max(charge.get(K::ShotsPerSalvo).or(1.0), 1.0), "charge level");
            }
        }
        // Weapon AI engagement ranges (`ai/combat/weapons_ai.rs` WeaponAi).
        for (key, fallback, rule) in [
            ("MinRange", crate::ai::combat::weapons_ai::DEFAULT_MIN_RANGE, "x ?? 0"),
            ("OptimalRange", crate::ai::combat::weapons_ai::DEFAULT_OPTIMAL_RANGE, "x ?? 30"),
            ("MaxRange", crate::ai::combat::weapons_ai::DEFAULT_MAX_RANGE, "x ?? 60"),
        ] {
            let v = level.field(key);
            let num = if v.is_nullish() { fallback } else { v.num() };
            let num = if num.is_finite() { num as f32 as f64 } else { fallback };
            push(out, "weapon", &name, key, num, rule);
        }
        if level.kind.thrown() {
            for (k, key, read, rule) in THROW_READS.iter() {
                push(out, "weapon", &name, key, read(level.get(*k)), rule);
            }
        }
        let ordnance_js = level.get(K::Ordnance);
        let Some(ord_name) = ordnance_js.get("class").str().map(str::to_ascii_lowercase) else { continue };
        let service = tables.as_ref().and_then(|t| t.services.get(index)).and_then(|levels| levels.first());
        let Some(ord) = service.and_then(|s| s.ordnance) else { continue };
        let ord_defs = crate::ordnance::module::defs_in(&mut world.ordnance);
        let Some(def) = ord_defs.ordnance.get(ord.0 as usize).cloned() else { continue };
        for (key, value, rule) in flight(&def.base, &def) {
            push(out, "ordnance", &ord_name, key, value, rule);
        }
        if let Some(t) = ord_defs.swbf2_tuning(ord).copied() {
            if let Some(range) = t.range {
                push(out, "ordnance", &ord_name, "Range", range, "as given");
            }
            if let Some(min_speed) = t.min_speed {
                push(out, "ordnance", &ord_name, "MinSpeed", min_speed, "as given");
            }
            push(out, "ordnance", &ord_name, "Acceleration", t.acceleration, "x, else 0");
            if let Some(last) = t.damage_final {
                push(out, "ordnance", &ord_name, "DamageFinalDamage", last, "as given");
                push(out, "ordnance", &ord_name, "DamageTransitionDelay", t.damage_transition_delay, "x, else 0");
                push(out, "ordnance", &ord_name, "DamageTransitionPeriod", t.damage_transition_period, "x, else 0");
            }
        }
        if let Some(hit) = tables.as_ref().and_then(|t| t.hit_policies.get(ord.0 as usize)).and_then(|h| *h) {
            if swbf2 && level.emitter {
                push(out, "ordnance", &ord_name, "Damage", level.arc.damage, "uncharged emitter");
                push(out, "ordnance", &ord_name, "MaxDamage", level.arc.max_damage, "fully charged emitter");
            } else {
                push(out, "ordnance", &ord_name, "Damage", hit.damage, "x || 0");
            }
            for (i, key) in HIT_SCALES.iter().enumerate() {
                push(out, "ordnance", &ord_name, key, hit.scales[i], "x ?? 1");
            }
            push(out, "ordnance", &ord_name, "ShieldScale", hit.shield, "x ?? 1");
        }
        for (field, live_field) in [("ExplosionImpact", &def.explosion_impact), ("ExplosionExpire", &def.explosion_expire)] {
            if let Field::Explosion(id) = live_field {
                let named = ordnance_js.get(field).get("class").str().map(str::to_ascii_lowercase);
                explosions.entry(named.unwrap_or_else(|| format!("{ord_name}/{field}"))).or_insert(*id);
            }
        }
    }
    // Only a carried weapon uses the infantry trigger's warm-up timer.
    let mut carried: Vec<crate::store::DefId> = Vec::new();
    for (index, class) in defs.classes.iter().enumerate() {
        let Some(class) = class else { continue };
        if class.get("base").is_str("soldier") && index < defs.classes.len() {
            carried.extend_from_slice(defs.loadout(crate::store::DefId(index as u32)));
        }
    }
    for id in carried {
        if !defs.weapons.has(id) {
            continue;
        }
        let level = defs.weapons.class(id).base();
        if let Some(name) = level.field("class").str() {
            if swbf2 {
                if !level.get(K::WarmUpTime).is_nullish() {
                    push(out, "weapon", name, "WarmUpTime", js_max(level.get(K::WarmUpTime).or(0.0), 0.0), "held trigger, seconds");
                }
            } else {
                let key = "WarmUpTime";
                push(out, "weapon", name, key, f64::NAN, UNREAD);
            }
        }
    }
    for (name, id) in explosions {
        let ord_defs = crate::ordnance::module::defs_in(&mut world.ordnance);
        let Some(def) = ord_defs.explosion.get(id.0 as usize).cloned() else { continue };
        push(out, "explosion", &name, "Damage", def.damage.or(0.0), "x || 0");
        push(out, "explosion", &name, "DamageRadiusInner", def.damage_radius_inner.or(0.0), "x || 0");
        push(out, "explosion", &name, "DamageRadiusOuter", def.damage_radius_outer.or(0.0), "x || 0");
        let blast = tables.as_ref().and_then(|t| t.blasts.get(id.0 as usize)).and_then(|b| *b);
        if let Some(blast) = blast {
            let packet = crate::combat::module::blast_packet_in(&mut world.combat, blast);
            for (i, key) in HIT_SCALES.iter().enumerate() {
                push(out, "explosion", &name, key, packet.hit.scales[i], "x ?? 1");
            }
            push(out, "explosion", &name, "ShieldScale", packet.hit.shield, "x ?? 1");
        }
    }
}

/// The game's damage scale names, in the order melee and thrown blades keep them.
const MELEE_SCALES: [&str; 5] = ["PersonScale", "AnimalScale", "DroidScale", "VehicleScale", "BuildingScale"];

/// A carried saber's edges and scales, and its thrown blade's numbers. An
/// edge's length and width are the last `LightSaberLength` / `LightSaberWidth`
/// (or `DamageEdgeLength` / `DamageEdgeWidth`, which the game writes to the
/// same edge) after the fire point that opens it.
fn melee(world: &mut World, out: &mut Vec<LiveValue>) {
    let Some(carried) = world.units.infantry.as_ref().map(|i| i.parity_melee()) else { return };
    let defs = crate::combat::module::defs_in(&mut world.combat);
    let mut names: BTreeMap<u32, (String, Option<String>)> = BTreeMap::new();
    for class in defs.weapons.classes.iter().flatten() {
        let level = class.base();
        let Some(name) = level.field("class").str().map(str::to_ascii_lowercase) else { continue };
        let ordnance = level.get(K::Ordnance).get("class").str().map(str::to_ascii_lowercase);
        names.insert(crate::combat::combo::zero_fnv1a_lower(&name), (name, ordnance));
    }
    for (hash, spec, thrown) in carried {
        let Some((name, _)) = names.get(&hash) else { continue };
        push(out, "melee", name, "NumDamageEdges", f64::from(spec.num_edges), "first x, else 1");
        for (i, edge) in spec.edges.iter().take(usize::from(spec.num_edges)).enumerate() {
            push(out, "melee", name, &format!("Edge{i} Length"), edge.default_length, "the edge's last length, else 1");
            push(out, "melee", name, &format!("Edge{i} Width"), edge.default_width, "the edge's last width, else 0.1");
        }
        for (key, scale) in MELEE_SCALES.iter().zip(spec.damage_scales) {
            push(out, "melee", name, key, scale, "last x, else 1");
        }
        push(out, "melee", name, "ShieldScale", spec.shield_scale, "last x, else 1");
        let Some((throw_hash, def)) = thrown else { continue };
        let Some((throw_name, Some(ordnance))) = names.get(&throw_hash) else { continue };
        push(out, "weapon", throw_name, "EnergyDrain", def.energy_drain, "as given");
        for (key, value) in [
            ("Velocity", def.velocity),
            ("LifeSpan", def.life_span),
            ("ReturnDuration", def.return_duration),
            ("RotationRate", def.rotation_rate),
            ("Damage", def.damage),
        ] {
            push(out, "ordnance", ordnance, key, value, "as given");
        }
        push(out, "ordnance", ordnance, "DamageLength", def.damage_length, "x, else the blade's edge 0 length");
        push(out, "ordnance", ordnance, "DamageWidth", def.damage_width, "x, else the blade's edge 0 width");
        push(out, "ordnance", ordnance, "Push", def.push, "x, else 0");
        for (key, scale) in MELEE_SCALES.iter().zip(def.damage_scales) {
            push(out, "ordnance", ordnance, key, scale, "x, else 1");
        }
        push(out, "ordnance", ordnance, "ShieldScale", def.shield_scale, "x, else 1");
    }
}

fn units(world: &mut World, out: &mut Vec<LiveValue>) {
    let mut seen: Vec<String> = Vec::new();
    let rows: Vec<(u32, String, f64, Option<crate::gen::Soldier>)> = world
        .sim
        .store
        .unit
        .iter()
        .map(|(r, u)| {
            let body = match &u.soldier {
                UnitBody::Soldier(s) => Some(s.clone()),
                UnitBody::Droideka(_) => None,
            };
            (r.slot, text(world, u.class_name).to_ascii_lowercase(), u.combat.max_health, body)
        })
        .collect();
    for (slot, name, health, body) in rows {
        if seen.contains(&name) {
            continue;
        }
        seen.push(name.clone());
        push(out, "soldier", &name, "MaxHealth", health, "x ?? class default");
        if let Some(no_enter) = world.fleet.parity_seats().and_then(|s| s.hulls.riders.get(&slot).or_else(|| s.crews.riders.get(&slot))).map(|f| f.no_enter) {
            push(out, "soldier", &name, "NoEnterVehicles", if no_enter != 0.0 { 1.0 } else { 0.0 }, "x != 0");
        }
        let Some(s) = body else { continue };
        for (key, value, rule) in [
            ("MaxSpeed", s.max_speed, "x ?? 9"),
            ("MaxStrafeSpeed", s.max_strafe, "x ?? 7"),
            ("MaxTurnSpeed", s.max_turn, "x ?? 2"),
            ("Acceleration", s.accel, "x ?? 70"),
            ("JetJump", s.jet.jump, "x ?? 7"),
            ("JetPush", s.jet.push, "x ?? 14"),
            ("JetFuelRechargeRate", s.jet.recharge, "x ?? 0"),
            ("JetFuelCost", s.jet.cost, "x ?? 0.2"),
            ("JetFuelInitialCost", s.jet.initial, "x ?? 0"),
            ("JetFuelMinBorder", s.jet.min_border, "x ?? 0.1"),
        ] {
            push(out, "soldier", &name, key, value, rule);
        }
    }
    for (name, t) in crate::world::admit::sequence::swbf2_classes(world) {
        let speeds = [
            ("stand", t.stand),
            ("crouch", t.crouch),
            ("sprint", t.sprint),
            ("jump", t.jump),
            ("jet", t.jet),
            ("roll", t.roll),
            ("tumble", t.tumble),
        ];
        for (posture, c) in speeds {
            for (axis, value) in [("forward", c.forward), ("strafe", c.strafe), ("turn", c.turn)] {
                push(out, "movement", &name, &format!("ControlSpeed {posture} {axis}"), value, "last row, else class default");
            }
        }
        for (key, value) in [
            ("SprintAccelerateTime", t.sprint_accelerate_time),
            ("EnergyBar", t.energy_capacity),
            ("EnergyRestore", t.energy_restore),
            ("EnergyRestoreIdle", t.energy_restore_idle),
            ("EnergyDrainSprint", t.energy_drain_sprint),
            ("EnergyMinSprint", t.energy_min_sprint),
            ("EnergyCostJump", t.energy_cost_jump),
            ("EnergyCostRoll", t.energy_cost_roll),
            ("JumpHeight", t.jump_height),
            ("JumpForwardSpeedFactor", t.jump_forward_speed_factor),
            ("JumpStrafeSpeedFactor", t.jump_strafe_speed_factor),
            ("RollSpeedFactor", t.roll_speed_factor),
        ] {
            push(out, "movement", &name, key, value, "last value, else class default");
        }
        if let Some(sprint_jump) = t.energy_cost_jump_sprint {
            push(out, "movement", &name, "EnergyCostJumpSprint", sprint_jump, "last value, else class default");
        }
    }
}

/// Each vehicle class of the battle, by its first hull: health, armour type,
/// motion, hover height and springs, walker legs, boost, eject, AI fields,
/// and per-seat limits, weapons, muzzles, aimers and riders.
fn vehicles(world: &mut World, out: &mut Vec<LiveValue>) {
    let mut seen: Vec<String> = Vec::new();
    let rows: Vec<(crate::store::Ref<crate::gen::Vehicle>, String, crate::gen::Vehicle)> =
        world.sim.store.vehicle.iter().map(|(r, v)| (r, text(world, v.name).to_ascii_lowercase(), v.clone())).collect();
    for (r, name, v) in rows {
        if seen.contains(&name) {
            continue;
        }
        seen.push(name.clone());
        let raw_name = text(world, v.name);
        let class = world.fleet.parity_class(&raw_name).or_else(|| world.fleet.parity_class(&name)).cloned();
        let pose = world.fleet.parity_pose(r.slot as usize).cloned();
        let hull_info = world.fleet.parity_hull(r.slot as usize).map(|(h, c)| (h.water_rule, h.creature, *c));
        let health_scale = crate::units::f3_hulls::health_scale_in(&world.units, r);
        let repairable = crate::units::f3_hulls::repairable_in(&world.units, r);

        push(out, "vehicle", &name, "MaxHealth", v.max_health, "x ?? 1000");
        push(out, "vehicle", &name, "HealthType", f64::from(health_scale), "0 person, 1 animal, 2 droid, 3 vehicle, 4 building");
        push(out, "vehicle", &name, "Repairable", if repairable { 1.0 } else { 0.0 }, "HealthType == vehicle");
        push(out, "vehicle", &name, "SeatCount", v.seats.len() as f64, "authored seats");
        if let Some(spot) = class.as_ref().and_then(|c| c.hit_locations.first()) {
            push(out, "vehicle", &name, "HitLocation", spot.scale, "the weak spot named earliest on a primitive the model has (scale 1 dropped)");
        } else {
            push(out, "vehicle", &name, "HitLocation", f64::NAN, UNREAD);
        }
        let boost = class.as_ref().and_then(|c| c.boost);
        let boosts = |out: &mut Vec<LiveValue>, walker: bool| {
            let Some(b) = boost else {
                for key in ["EnergyBar", "EnergyAutoRestore", "EnergyBoostDrain", "BoostSpeed", "BoostAcceleration"] {
                    push(out, "vehicle", &name, key, f64::NAN, UNREAD);
                }
                return;
            };
            push(out, "vehicle", &name, "BoostSpeed", b.speed, if walker { "x, a boost when above MaxSpeed" } else { "x, a boost when above 0" });
            push(out, "vehicle", &name, "EnergyBar", b.bar, "x ?? 100, raised to a later EnergyMinSprint above it");
            push(out, "vehicle", &name, "EnergyAutoRestore", b.restore, "x ?? 0");
            push(out, "vehicle", &name, "EnergyBoostDrain", b.drain, "x ?? 0");
            push(out, "vehicle", &name, "BoostAcceleration", b.acceleration.unwrap_or(f64::NAN), if walker { UNREAD } else { "x ?? 0" });
        };
        for unread in [
            "MaxShield",
            "AddShield",
            "PilotSkillRepairScale",
            "TimeRequiredToEject",
            "EjectResistance",
            "TimeTilReboard",
            "AIGoalWeight",
            "AICollisionRadius",
            "AIUseHoverPhysics",
        ] {
            push(out, "vehicle", &name, unread, f64::NAN, UNREAD);
        }

        if v.flying {
            for (key, value) in [("MinSpeed", v.min_speed), ("MidSpeed", v.mid_speed), ("BoostSpeed", v.boost_speed)] {
                if let Some(value) = value {
                    push(out, "vehicle", &name, key, value, "as given");
                }
            }
            if let Some((_, _, cfg)) = hull_info {
                push(out, "vehicle", &name, "MaxSpeed", cfg.max_speed, "x ?? 30");
                push(out, "vehicle", &name, "Acceleraton", cfg.acceleration, "x ?? 5");
                push(out, "vehicle", &name, "TurnRate", cfg.turn_rate, "max(x ?? 2, 1.5)");
                push(out, "vehicle", &name, "PitchRate", cfg.pitch_rate, "x ?? 1");
                push(out, "vehicle", &name, "TurnFilter", cfg.turn_filter, "x ?? 10");
                push(out, "vehicle", &name, "PitchFilter", cfg.pitch_filter, "x ?? 10");
                push(out, "vehicle", &name, "TakeoffHeight", cfg.takeoff_height, "x ?? 5");
                push(out, "vehicle", &name, "TakeoffTime", cfg.takeoff_time, "x ?? 5");
                push(out, "vehicle", &name, "TakeoffSpeed", cfg.takeoff_speed, "x ?? 3");
                push(out, "vehicle", &name, "LandedHeight", cfg.landed_height, "x ?? 0");
                push(out, "vehicle", &name, "LandingTime", cfg.landing_time, "x ?? 5");
                push(out, "vehicle", &name, "LandingSpeed", cfg.landing_speed, "x ?? 3");
            }
            let tuning = crate::flight::config::Tuning::of(crate::flight::config::flight_class(&name));
            push(out, "vehicle", &name, "EnergyBar", 100.0, "flight power bar (fixed 100)");
            push(out, "vehicle", &name, "EnergyAutoRestore", tuning.power_recharge, "flight class tuning");
            push(out, "vehicle", &name, "EnergyBoostDrain", tuning.power_drain, "flight class tuning");
            push(out, "vehicle", &name, "BoostAcceleration", f64::NAN, UNREAD);
        } else if v.walking {
            push(out, "vehicle", &name, "MaxSpeed", v.speed, "2005: x; 2004: the walk clips' pace, else x ?? 12");
            push(out, "vehicle", &name, "MaxStrafeSpeed", v.strafe_speed, "2005: max(x ?? 0, 0); 2004: 0");
            boosts(out, true);
            push(out, "vehicle", &name, "Acceleraton", v.acceleration, "x ?? 8, times the pace for an animal");
            push(out, "vehicle", &name, "Deceleration", v.deceleration, "x ?? 10");
            push(out, "vehicle", &name, "MaxTurnSpeed", v.turn_rate, "x ?? 1.7");
            let creature = hull_info.is_some_and(|(_, c, _)| c);
            if !creature {
                let legs = class.as_ref().and_then(|c| c.legs.as_ref());
                push(out, "vehicle", &name, "LegPairCount", legs.map_or(0.0, |l| l.pairs.len() as f64), "parsed leg pairs");
                if let Some(legs) = legs {
                    push(out, "vehicle", &name, "LegRayHitLength", legs.ray_length, "x ?? 4");
                    push(out, "vehicle", &name, "WalkerWidth", legs.width, "x ?? 1");
                    push(out, "vehicle", &name, "WalkerOrientRoll", if legs.orient_roll { 1.0 } else { 0.0 }, "x != 0");
                }
            }
            if let Some((Some(rule), _, _)) = hull_info {
                push(out, "vehicle", &name, "WaterDamageAmount", rule.amount, "as given");
                push(out, "vehicle", &name, "WaterDamageInterval", rule.interval, "x ?? 1");
            }
            let stopped = class.as_ref().and_then(|c| c.turn_speeds.map(|t| t[0]).or(c.walker_turn.map(|t| t / 2.0)));
            push(out, "vehicle", &name, "StoppedTurnSpeed", stopped.unwrap_or(f64::NAN), "x ?? 0.1, the hull turns at twice it");
            for (at, key) in [(1, "ForwardTurnSpeed"), (2, "BoostTurnSpeed")] {
                match class.as_ref().and_then(|c| c.turn_speeds) {
                    Some(turn) => push(out, "vehicle", &name, key, turn[at], if at == 1 { "x ?? 0.1, the hull turns at twice it" } else { "x ?? 0.01, the hull turns at twice it" }),
                    None => push(out, "vehicle", &name, key, f64::NAN, UNREAD),
                }
            }
            for unread in ["PCMaxTurnSpeed", "EnergyCostJump"] {
                push(out, "vehicle", &name, unread, f64::NAN, UNREAD);
            }
        } else {
            push(out, "vehicle", &name, "ForwardSpeed", v.speed, "x ?? 20");
            push(out, "vehicle", &name, "ReverseSpeed", v.reverse_speed, "x ?? 10");
            push(out, "vehicle", &name, "StrafeSpeed", v.strafe_speed, "x ?? 15");
            push(out, "vehicle", &name, "Acceleration", v.acceleration, "x ?? 10");
            push(out, "vehicle", &name, "Deceleration", v.deceleration, "x ?? 5");
            push(out, "vehicle", &name, "TurnRate", v.turn_rate, "TurnRate, else MaxTurnSpeed, else 1.7");
            boosts(out, false);
            if let Some(h) = class.as_ref().map(|c| &c.hover) {
                for (key, value, rule) in [
                    ("SetAltitude", h.altitude, "x ?? 1"),
                    ("GravityScale", h.gravity_scale, "x ?? 1"),
                    ("LiftSpring", h.lift_spring, "x ?? 5"),
                    ("LiftDamp", h.lift_damp, "x ?? 2"),
                    ("Traction", h.traction, "x ?? 10"),
                    ("LevelSpring", h.level_spring, "x ?? 10"),
                    ("LevelDamp", h.level_damp, "x ?? 3"),
                    ("VelocitySpring", h.velocity_spring, "x ?? 15"),
                    ("VelocityDamp", h.velocity_damp, "x ?? 5"),
                    ("OmegaXSpring", h.omega_x_spring, "x ?? 3"),
                    ("OmegaXDamp", h.omega_x_damp, "x ?? 1"),
                    ("OmegaZSpring", h.omega_z_spring, "x ?? 3"),
                    ("OmegaZDamp", h.omega_z_damp, "x ?? 1"),
                    ("FloatsOnWater", f64::from(u8::from(h.floats)), "x ?? 1"),
                    ("SpringCount", h.springs.len() as f64, "AddSpringBody count (max 6)"),
                ] {
                    push(out, "vehicle", &name, key, value, rule);
                }
            }
            for unread in [
                "TurnFilter",
                "PCTurnRate",
                "PCMaxTurnSpeed",
                "MaxTerrainAngle",
                "ReverseBackwardSteering",
                "MovingTurnOnly",
            ] {
                push(out, "vehicle", &name, unread, f64::NAN, UNREAD);
            }
        }

        // Per-seat limits, rates, weapons, muzzles, aimers and riders.
        for (i, view) in v.seat_views.iter().enumerate() {
            let subject = format!("{name}/seat{i}");
            if !(v.flying && i == 0) {
                push(out, "seat", &subject, "PitchLimitMin", view.pitch_limits[0].to_degrees(), "up-positive degrees");
                push(out, "seat", &subject, "PitchLimitMax", view.pitch_limits[1].to_degrees(), "up-positive degrees");
                let (yaw_min, yaw_max) = view.yaw_limits.map_or((-180.0, 180.0), |[a, b]| (a.to_degrees(), b.to_degrees()));
                push(out, "seat", &subject, "YawLimitMin", yaw_min, "degrees, else -180");
                push(out, "seat", &subject, "YawLimitMax", yaw_max, "degrees, else 180");
            }
            if let Some(&(turn, pitch)) = class.as_ref().and_then(|c| c.seat_rates.get(i)) {
                push(out, "seat", &subject, "TurnRate", turn, "seat TurnRate, else body");
                push(out, "seat", &subject, "PitchRate", pitch, "seat PitchRate, else 1");
            }
            if let Some(p) = pose.as_ref() {
                if let Some(sp) = p.seats.get(i) {
                    push(out, "seat", &subject, "WeaponCount", sp.weapons.len() as f64, "authored weapons");
                    let aimers: usize = sp.weapons.iter().map(|w| w.aimers.len()).sum();
                    push(out, "seat", &subject, "AimerCount", aimers as f64, "parsed aimers");
                    if let Some(rig_seat) = p.rig.seats.get(i) {
                        let muzzles: usize = rig_seat.weapons.iter().map(|w| w.muzzles.len()).sum();
                        push(out, "seat", &subject, "MuzzleCount", muzzles as f64, "resolved fire points");
                        let shown = rig_seat.rider.as_ref().is_some_and(|rd| rd.node.is_some());
                        push(out, "seat", &subject, "RiderShown", if shown { 1.0 } else { 0.0 }, "pilot anim + bone resolved");
                        if let Some(rd) = rig_seat.rider.as_ref() {
                            push(out, "seat", &subject, "IsPilotExposed", if rd.shootable { 1.0 } else { 0.0 }, "IsPilotExposed ?? 1");
                        }
                    }
                    if let Some(a) = sp.weapons.iter().flat_map(|w| w.aimers.iter()).next() {
                        push(out, "seat", &subject, "AimerPitchLimitMin", a.pitch_limits[0].to_degrees(), "degrees, else -45");
                        push(out, "seat", &subject, "AimerPitchLimitMax", a.pitch_limits[1].to_degrees(), "degrees, else 45");
                        push(out, "seat", &subject, "AimerYawLimitMin", a.yaw_limits[0].to_degrees(), "degrees, else -30");
                        push(out, "seat", &subject, "AimerYawLimitMax", a.yaw_limits[1].to_degrees(), "degrees, else 30");
                        push(out, "seat", &subject, "AimerYawRate", a.yaw_rate, "x ?? 2");
                        push(out, "seat", &subject, "AimerPitchRate", a.pitch_rate, "x ?? 1");
                    }
                    if let Some(ammo) = world.fleet.parity_seat_weapon_ammo(r.slot as usize, i, 0) {
                        push(out, "seat", &subject, "WeaponAmmo", ammo, "weapon 0 ammo");
                    }
                }
            }
        }
    }
}

/// Each mounted turret class of the battle, by its first placed turret:
/// health, respawn, limits, turn rate, aimer rates, muzzles, rider and auto mode.
fn turrets(world: &mut World, out: &mut Vec<LiveValue>) {
    let Some(seats) = world.fleet.parity_seats() else { return };
    let props = crate::units::f3_props::parity_turrets_in(&world.units);
    let mut seen: Vec<String> = Vec::new();
    for (index, t) in seats.crews.turrets.iter().enumerate() {
        let Some(name) = world.fleet.turret_classes.get(index).filter(|n| !n.is_empty()) else { continue };
        if seen.contains(name) {
            continue;
        }
        seen.push(name.clone());
        let d = &t.desc;
        if let Some(&(_, max_health, respawn, self_piloted)) = props.iter().find(|&&(slot, ..)| slot == t.turret.slot) {
            push(out, "mounted turret", name, "MaxHealth", max_health, "x ?? inf");
            push(out, "mounted turret", name, "RespawnTime", respawn, "x ?? inf");
            push(out, "mounted turret", name, "SelfPiloted", if self_piloted { 1.0 } else { 0.0 }, "PilotType == self");
        }
        push(out, "mounted turret", name, "PitchLimitMin", d.pitch_limits[0].to_degrees(), "up-positive degrees");
        push(out, "mounted turret", name, "PitchLimitMax", d.pitch_limits[1].to_degrees(), "up-positive degrees");
        let (yaw_min, yaw_max) = d.yaw_limits.map_or((-180.0, 180.0), |[a, b]| (a.to_degrees(), b.to_degrees()));
        push(out, "mounted turret", name, "YawLimitMin", yaw_min, "degrees, else -180");
        push(out, "mounted turret", name, "YawLimitMax", yaw_max, "degrees, else 180");
        push(out, "mounted turret", name, "AimerPitchLimitMin", d.gun_pitch_limits[0].to_degrees(), "2005: aimer within view; 2004: aimer or view");
        push(out, "mounted turret", name, "AimerPitchLimitMax", d.gun_pitch_limits[1].to_degrees(), "2005: aimer within view; 2004: aimer or view");
        push(out, "mounted turret", name, "AimerYawLimitMin", d.gun_yaw_limits[0].to_degrees(), "degrees, else -30");
        push(out, "mounted turret", name, "AimerYawLimitMax", d.gun_yaw_limits[1].to_degrees(), "degrees, else 30");
        push(out, "mounted turret", name, "MaxTurnSpeed", d.turn_rate, "x ?? 2");
        push(out, "mounted turret", name, "TurnFilter", d.filter, "x ?? 10");
        push(out, "mounted turret", name, "AimerPitchRate", d.gun_pitch_rate, "x ?? 1");
        push(out, "mounted turret", name, "AimerYawRate", d.gun_yaw_rate, "x ?? 2");
        push(out, "mounted turret", name, "MuzzleCount", t.rig.fire_points.len() as f64, "resolved fire points");
        push(out, "mounted turret", name, "RiderShown", if d.rider { 1.0 } else { 0.0 }, "Pilot9Pose or PilotAnimation");
        if d.rider {
            push(out, "mounted turret", name, "IsPilotExposed", if d.shootable { 1.0 } else { 0.0 }, "IsPilotExposed ?? 1");
        }
    }
}

/// Each vehicle spawn pad's respawn and abandonment times.
fn pads(world: &mut World, out: &mut Vec<LiveValue>) {
    for (i, desc) in world.fleet.parity_descs().iter().enumerate() {
        let base = desc.name.strip_suffix(&format!("_{i}")).unwrap_or(&desc.name);
        let subject = if base.is_empty() { format!("pad{i}") } else { base.to_ascii_lowercase() };
        push(out, "pad", &subject, "SpawnTime", desc.respawn_time, "x ?? 45");
        if let Some(t) = desc.decay_time {
            push(out, "pad", &subject, "DecayTime", t, "as given");
        }
        if let Some(t) = desc.expire_enemy {
            push(out, "pad", &subject, "ExpireTimeEnemy", t, "as given");
        }
        if let Some(t) = desc.expire_field {
            push(out, "pad", &subject, "ExpireTimeField", t, "as given");
        }
    }
}

/// Space craft use a separate flight profile from ground-map flyers. Turret
/// aim is measured in degrees here, the unit of the authored limits.
fn space(world: &World, out: &mut Vec<LiveValue>) {
    let Some(battle) = world.space() else { return };
    for p in &battle.profiles {
        for (key, value) in [
            ("MaxHealth", p.max_health), ("MinSpeed", p.min_speed), ("MidSpeed", p.mid_speed),
            ("MaxSpeed", p.max_speed), ("BoostSpeed", p.boost_speed), ("Acceleration", p.acceleration),
            ("BoostAcceleration", p.boost_acceleration), ("TurnRate", p.turn_rate),
            ("PitchRate", p.pitch_rate), ("RollRate", p.roll_rate),
        ] {
            push(out, "space craft", &p.class_name, key, value, "flight chassis");
        }
    }
    for b in &battle.buildings {
        let Some(t) = &b.turret else { continue };
        if let Some(facts) = world.space_building_snapshot(b.building_index) {
            push(out, "turret", &b.name, "MaxHealth", facts.max_health, "placed hull");
        }
        for (key, angle) in [
            ("YawLimits min", t.yaw_min), ("YawLimits max", t.yaw_max),
            ("PitchLimits min", t.pitch_min), ("PitchLimits max", t.pitch_max),
        ] {
            push(out, "turret", &b.name, key, angle.to_degrees(), "effective aim limit in degrees");
        }
    }
}

/// A ground emplacement has separate limits for its view and gun barrel.
fn ground_turrets(world: &World, out: &mut Vec<LiveValue>) {
    use crate::battle::rules::events::ObjectHandle;
    use crate::units::f3_props;
    use crate::vehicles::module::f2::live_seats;
    if world.space().is_some() || live_seats::wire_turret_count_in(&world.fleet) == 0 { return; }
    let Some(mission) = world.mission_view() else { return };
    let seats = live_seats::seats_ref(&world.fleet);
    for turret in &seats.crews.turrets {
        let Some((index, _, _, _)) = f3_props::wire_turret_in(&world.units, &world.battle, &world.sim.store, turret.turret) else { continue };
        let handle = ObjectHandle::Prop(f3_props::owner_in(world, index));
        let Some(name) = mission.rules.named_objects().row(&handle).ok().and_then(|r| r.name.as_deref()) else { continue };
        if let Some((_, _, _, health, _, _, _)) = f3_props::building_core_in(world, index) {
            push(out, "ground turret", name, "MaxHealth", health, "placed hull");
        }
        let desc = &turret.desc;
        let half_turn = std::f64::consts::PI;
        for (key, pair) in [
            ("YawLimits", desc.yaw_limits.unwrap_or([-half_turn, half_turn])), ("PitchLimits", desc.pitch_limits),
            ("AimerYawLimits", desc.gun_yaw_limits), ("AimerPitchLimits", desc.gun_pitch_limits),
        ] {
            for (bound, angle) in ["min", "max"].into_iter().zip(pair) {
                push(out, "ground turret", name, &format!("{key} {bound}"), angle.to_degrees(), "aim limit in degrees");
            }
        }
    }
}
fn posts(world: &mut World, out: &mut Vec<LiveValue>) {
    let rows: Vec<(String, f64, f64, Option<f64>)> = world
        .sim
        .store
        .post
        .iter()
        .map(|(_, p)| (text(world, p.name), p.capture_time, p.neutralize_time, p.value_bleed))
        .collect();
    for (name, capture, neutralize, bleed) in rows {
        let swbf2 = world.movement.family() == bfe_family::GameFamily::Swbf2;
        push(out, "post", &name, "captureTime", capture, if swbf2 { "placed post, class, then mission rule" } else { "mission rule, else 10" });
        push(out, "post", &name, "neutralizeTime", neutralize, if swbf2 { "placed post, class, then mission rule" } else { "mission rule, else 12" });
        if let Some(bleed) = bleed {
            push(out, "post", &name, "valueBleed", bleed, "as given");
        }
    }
}

fn teams(world: &mut World, out: &mut Vec<LiveValue>) {
    let battle = &world.sim.store.battle;
    let mut rows = Vec::new();
    for (team, &count) in battle.reinforcements.iter() {
        rows.push((format!("team{team}"), "reinforcements".to_string(), count));
    }
    // A bleed rule: the rate a team loses reinforcements at while it holds
    // fewer posts than `below`.
    for (team, rules) in battle.bleed_rules.iter() {
        for [below, rate] in rules {
            rows.push((format!("team{team}"), format!("bleed below {below}"), *rate));
        }
    }
    for (subject, key, value) in rows {
        push(out, "team", &subject, &key, value, "mission rule");
    }
}
