//! End-to-end 2005 infantry & hero hand-weapon simulation census (`#[ignore]`).
//!
//! Walks prepared 2005 content under `BFE_SWBF2_PREPARED`, admits live worlds covering
//! every faction and native side, and compares prepared ODF definitions against the exact
//! values read at the point of use by our running simulation (`CombatDefs`, `WeaponClass`,
//! `OrdnanceDefs`, `Swbf2OrdnanceTuning`, `HitPacket`, `BlastPacket`, `WeaponService`,
//! `secondary_ordnance`, and spawned `Arsenal` weapon slots/channels).
//!
//! Run with:
//! `BFE_SWBF2_PREPARED=<path> cargo test -p sim --lib world::swbf2_guns_census -- --ignored --nocapture`

use crate::combat::defs::K;
use crate::combat::weapons::{arm, Arsenal};
use crate::ordnance::defs::{Field, OrdnanceDef};
use crate::store::DefId;
use crate::world::admit::mission::{admit_developer_mission, MissionPreferences, MissionSelection};
use crate::world::admit::{Bots, Options};
use crate::world::owner::World;
use bfe_content::files::Files;
use bfe_content::Value;
use bfe_family::GameFamily;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

struct DirFiles(PathBuf);

impl Files for DirFiles {
    fn read(&self, path: &str) -> Option<Rc<[u8]>> {
        let bytes = std::fs::read(self.0.join(path.trim_start_matches('/'))).ok()?;
        Some(Rc::from(bytes))
    }
}

fn swbf2_root() -> PathBuf {
    std::env::var_os("BFE_SWBF2_PREPARED")
        .map(PathBuf::from)
        .expect("BFE_SWBF2_PREPARED env var must point to prepared 2005 .content dir")
}

/// Parses expected weapon slots and channels from raw prepared `properties`.
/// Soldiers default omitted `WeaponChannel` to `0` and clamp `> 1` to `0`;
/// walker droids default each `WeaponSection` to its section index.
fn expected_unit_channels(unit_raw: &Value, is_soldier: bool) -> BTreeMap<String, (u32, u32)> {
    let mut out: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let Some(pairs) = unit_raw.get("properties").and_then(Value::as_array) else {
        return out;
    };
    let mut section: u32 = 0;
    let mut slot_names: BTreeMap<u32, String> = BTreeMap::new();
    let mut slot_channels: BTreeMap<u32, u32> = BTreeMap::new();
    for pair in pairs {
        let k = pair.at(0).and_then(Value::as_str).unwrap_or("");
        let v = pair.at(1).and_then(Value::as_str).unwrap_or("");
        if k.eq_ignore_ascii_case("WeaponSection") {
            if let Ok(n) = v.trim().parse::<i32>() {
                section = (n - 1).max(0) as u32;
            }
        } else if k.eq_ignore_ascii_case("WeaponName") {
            slot_names.insert(section, v.trim().to_ascii_lowercase());
            slot_channels.entry(section).or_insert(if is_soldier { 0 } else { section });
        } else if k.eq_ignore_ascii_case("WeaponChannel") {
            let ch = v.trim().parse::<i32>().unwrap_or(0);
            slot_channels.insert(section, if is_soldier { if ch == 1 { 1 } else { 0 } } else { ch.max(0) as u32 });
        } else if let Some(rest) = k.strip_prefix("WeaponName").or_else(|| k.strip_prefix("weaponname")) {
            if let Ok(n) = rest.parse::<u32>() {
                let idx = n.saturating_sub(1);
                slot_names.insert(idx, v.trim().to_ascii_lowercase());
                slot_channels.entry(idx).or_insert(0);
            }
        } else if let Some(rest) = k.strip_prefix("WeaponChannel").or_else(|| k.strip_prefix("weaponchannel")) {
            if let Ok(n) = rest.parse::<u32>() {
                let idx = n.saturating_sub(1);
                let ch = v.trim().parse::<i32>().unwrap_or(0);
                slot_channels.insert(idx, if is_soldier { if ch == 1 { 1 } else { 0 } } else { ch.max(0) as u32 });
            }
        }
    }
    for (idx, name) in slot_names {
        let ch = slot_channels.get(&idx).copied().unwrap_or(0);
        out.insert(name, (idx, ch));
    }
    out
}

fn prop_str_base<'a>(val: &'a Value, key: &str) -> Option<&'a str> {
    if let Some(pairs) = val.get("properties").and_then(Value::as_array) {
        let end = pairs
            .iter()
            .position(|p| p.at(0).and_then(Value::as_str).is_some_and(|k| k.eq_ignore_ascii_case("NextCharge")))
            .unwrap_or(pairs.len());
        if let Some(found) = pairs[..end]
            .iter()
            .rev()
            .find(|p| p.at(0).and_then(Value::as_str).is_some_and(|k| k.eq_ignore_ascii_case(key)))
            .and_then(|p| p.at(1))
            .and_then(Value::as_str)
        {
            return Some(found);
        }
        // Only fall back to top-level when no NextCharge split overwrote it.
        if end < pairs.len() {
            return None;
        }
    }
    val.get(key).and_then(Value::as_str)
}

fn prop_f64_base(val: &Value, key: &str) -> Option<f64> {
    if let Some(s) = prop_str_base(val, key) {
        if let Ok(n) = s.trim().parse::<f64>() {
            return Some(n);
        }
    }
    let has_next_charge = val
        .get("properties")
        .and_then(Value::as_array)
        .is_some_and(|pairs| {
            pairs
                .iter()
                .any(|p| p.at(0).and_then(Value::as_str).is_some_and(|k| k.eq_ignore_ascii_case("NextCharge")))
        });
    if has_next_charge {
        return None;
    }
    prop_f64(val, key)
}

fn prop_str<'a>(val: &'a Value, key: &str) -> Option<&'a str> {
    if let Some(s) = val.get(key).and_then(Value::as_str) {
        return Some(s);
    }
    let pairs = val.get("properties").and_then(Value::as_array)?;
    pairs
        .iter()
        .rev()
        .find(|p| p.at(0).and_then(Value::as_str).is_some_and(|k| k.eq_ignore_ascii_case(key)))
        .and_then(|p| p.at(1))
        .and_then(Value::as_str)
}

fn prop_f64(val: &Value, key: &str) -> Option<f64> {
    if let Some(v) = val.get(key) {
        if let Some(n) = v.as_f64() {
            return Some(n);
        }
        if let Some(s) = v.as_str() {
            if let Ok(n) = s.trim().parse::<f64>() {
                return Some(n);
            }
        }
    }
    let s = prop_str(val, key)?;
    s.trim().parse::<f64>().ok()
}

fn field_num(f: &Field) -> Option<f64> {
    match f {
        Field::Num(n) => Some(*n),
        _ => None,
    }
}

fn approx_eq(a: f64, b: f64) -> bool {
    if a.is_nan() && b.is_nan() {
        return true;
    }
    (a - b).abs() <= 1e-4_f64.max(a.abs().max(b.abs()) * 1e-4)
}

fn read_side_units(root: &Path) -> BTreeMap<String, BTreeMap<String, Value>> {
    let mut sides = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(root.join("sides")) else {
        return sides;
    };
    for entry in entries.flatten() {
        let side = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path().join("units.json");
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        let Ok(doc) = bfe_content::json::parse_bytes(&raw) else {
            continue;
        };
        let mut map = BTreeMap::new();
        if let Some(units) = doc.get("units").and_then(Value::as_object) {
            for (uname, uval) in units.entries() {
                let eb = uval
                    .get("engineBase")
                    .or_else(|| uval.get("base"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if matches!(eb, "soldier" | "walkerdroid") {
                    map.insert(uname.to_ascii_lowercase(), uval.clone());
                }
            }
        }
        if !map.is_empty() {
            sides.insert(side, map);
        }
    }
    sides
}

fn discover_missions(root: &Path) -> Vec<(String, String, String, String)> {
    if let Ok(list) = std::env::var("CENSUS_MISSIONS") {
        let mut out = Vec::new();
        for item in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let parts: Vec<&str> = item.split(':').collect();
            if parts.len() == 3 {
                let side = if parts[1] == "cw" { "rep" } else { "all" };
                out.push((parts[0].into(), parts[1].into(), parts[2].into(), side.into()));
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    let Ok(raw) = std::fs::read(root.join("missions.json")) else {
        return Vec::new();
    };
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for m in doc["missions"].as_array().into_iter().flatten() {
        let Some(map) = m["map"].as_str() else { continue };
        let Some(era) = m["era"].as_str() else { continue };
        let Some(mode) = m["mode"].as_str() else { continue };
        if !matches!(mode, "con" | "eli" | "ass" | "hunt") {
            continue;
        }
        let side = if era == "cw" { "rep" } else { "all" };
        out.push((map.into(), era.into(), mode.into(), side.into()));
    }
    out
}

#[derive(Default)]
struct DiffCounts {
    missing_weapons: usize,
    wrong_channels: usize,
    warmup_ignored: usize,
    secondary_ordnance_missing: usize,
    damage_or_falloff_diffs: usize,
    scale_diffs: usize,
    speed_life_range_diffs: usize,
    explosion_diffs: usize,
    rate_spread_ammo_diffs: usize,
    classes_seen: usize,
    weapons_audited: usize,
}

#[test]
#[ignore]
fn swbf2_sim_guns_census() {
    let root = swbf2_root();
    let files = DirFiles(root.clone());
    let side_units = read_side_units(&root);

    let mut total_expected_classes = 0usize;
    for (side, units) in &side_units {
        total_expected_classes += units.len();
        eprintln!("PREPARED_SIDE side={side} soldier_classes={}", units.len());
    }

    let missions = discover_missions(&root);
    let mut seen_classes: BTreeSet<String> = BTreeSet::new();
    let mut counts = DiffCounts::default();
    let mut diff_rows: Vec<String> = Vec::new();

    for (map, era, mode, side) in &missions {
        if seen_classes.len() >= total_expected_classes {
            break;
        }
        let selection = MissionSelection {
            family: GameFamily::Swbf2,
            map: map.clone(),
            era: era.clone(),
            mode: mode.clone(),
            seed: 7,
        };
        let options = Options {
            family: GameFamily::Swbf2,
            map: map.clone(),
            side: side.clone(),
            mode: mode.clone(),
            seed: 7,
            heroes: true,
            bots: Bots::read("classic", "medium", "full"),
            ..Default::default()
        };
        let mut world = World::new();
        let admitted = admit_developer_mission(
            &mut world,
            &files,
            &options,
            &selection,
            MissionPreferences {
                bots_per_team: Some(0),
                direct_spawn: false,
                ..Default::default()
            },
        );
        let Ok((_admitted, journal, _telemetry)) = admitted else {
            continue;
        };

        let mut live_class_ids: BTreeMap<String, DefId> = BTreeMap::new();
        for (_, unit) in world.sim.store.unit.iter() {
            let uname = String::from_utf16_lossy(world.sim.strings.units(unit.class_name))
                .to_ascii_lowercase();
            live_class_ids.entry(uname).or_insert(unit.class_def);
        }
        for class_entry in &journal.resources.definitions.classes {
            let cname = journal.resources.definitions.names.text(class_entry.name);
            let cname_lower = cname.to_ascii_lowercase();
            if seen_classes.contains(&cname_lower) || live_class_ids.contains_key(&cname_lower) {
                continue;
            }
            let sid = world.sim.strings.intern_str(cname);
            if let Some(uref) = world.acquire_spawn_body(sid) {
                if let Some(unit) = world.sim.store.unit.get(uref) {
                    live_class_ids.insert(cname_lower, unit.class_def);
                }
            }
        }

        if era == "cw" && crate::combat::powers::world::powers_in(&world).is_none() {
            diff_rows.push(format!("POWERS_REFUSED\t{map}:{era}:{mode}"));
        }
        let combat_defs = crate::combat::module::defs_in(&mut world.combat);
        let ord_defs = crate::ordnance::module::defs_in(&mut world.ordnance);
        let unit_tables = crate::units::f3::census_tables_in(&world.units)
            .expect("admitted world has prepared unit tables");

        for class_entry in &journal.resources.definitions.classes {
            let cname = journal.resources.definitions.names.text(class_entry.name);
            let cname_lower = cname.to_ascii_lowercase();
            let cside = journal.resources.definitions.names.text(class_entry.side);
            let Some(raw_unit) = side_units.get(cside).and_then(|u| u.get(&cname_lower)) else {
                continue;
            };
            if seen_classes.contains(&cname_lower) {
                continue;
            }
            let Some(live_cid) = live_class_ids.get(&cname_lower).copied() else {
                continue;
            };
            seen_classes.insert(cname_lower.clone());
            counts.classes_seen += 1;

            let Some(_reg_id) = class_entry.registry_id else {
                diff_rows.push(format!("CLASS_UNREGISTERED\t{cside}\t{cname}\tmission={map}:{era}:{mode}"));
                continue;
            };

            let is_soldier = raw_unit
                .get("engineBase")
                .or_else(|| raw_unit.get("base"))
                .and_then(Value::as_str)
                == Some("soldier");
            let expected_channels = expected_unit_channels(raw_unit, is_soldier);
            let raw_weapons = raw_unit
                .get("weapons")
                .and_then(Value::as_array)
                .map_or(&[][..], |a| a);

            let loadout = combat_defs.loadout(live_cid);
            let mut armed = arm(loadout, &combat_defs.weapons, true);
            let mut selected = [0.0, 0.0];
            let arsenal = Arsenal { weapons: &mut armed, selected: &mut selected };
            let ch0 = arsenal.channel(&combat_defs.weapons, 0);
            let ch1 = arsenal.channel(&combat_defs.weapons, 1);

            // Map live weapon class names in loadout -> (loadout_idx, DefId)
            let mut live_by_name: BTreeMap<String, Vec<(usize, DefId)>> = BTreeMap::new();
            for (li, &wid) in loadout.iter().enumerate() {
                let wcls = combat_defs.weapons.class(wid);
                let wname = wcls
                    .base()
                    .field("class")
                    .str()
                    .or_else(|| wcls.base().field("weapon").str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                live_by_name.entry(wname).or_default().push((li, wid));
            }

            eprintln!(
                "CLASS\t{cside}\t{cname}\tmission={map}:{era}:{mode}\traw_slots={}\tlive_loadout={}\tch0={}\tch1={}",
                raw_weapons.len(),
                loadout.len(),
                ch0.len(),
                ch1.len()
            );

            for (slot_i, raw_w) in raw_weapons.iter().enumerate() {
                let wname = raw_w
                    .get("class")
                    .or_else(|| raw_w.get("weapon"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let wname_lower = wname.to_ascii_lowercase();
                let wbase = raw_w.get("base").and_then(Value::as_str).unwrap_or("");
                let is_saber = wbase == "melee" || wbase == "meleethrow";
                if is_saber {
                    continue;
                }
                counts.weapons_audited += 1;

                let unlock = prop_f64(raw_w, "MedalsTypeToUnlock").unwrap_or(-1.0);
                let is_award = unlock >= 0.0;
                if wname_lower.contains("award") && !is_award {
                    diff_rows.push(format!(
                        "AWARD_WITHOUT_UNLOCK\t{cside}\t{cname}\tslot={slot_i}\tweapon={wname}\tprep_ch={:?}",
                        raw_w.get("channel")
                    ));
                }
                let exp_ch = expected_channels
                    .get(&wname_lower)
                    .map(|&(_, ch)| ch)
                    .unwrap_or_else(|| {
                        let c = raw_w.get("channel").and_then(Value::as_f64).unwrap_or(0.0) as i32;
                        if c == 1 { 1 } else { 0 }
                    });
                let prep_ch = raw_w.get("channel").and_then(Value::as_f64).unwrap_or(0.0);

                let live_entry = live_by_name.get(&wname_lower).and_then(|v| v.first()).copied();
                let Some((li, wid)) = live_entry else {
                    if !is_award {
                        counts.missing_weapons += 1;
                        diff_rows.push(format!(
                            "MISSING_WEAPON\t{cside}\t{cname}\tslot={slot_i}\tweapon={wname}\tbase={wbase}\texp_ch={exp_ch}\tprep_ch={prep_ch}\taward={is_award}"
                        ));
                    }
                    continue;
                };

                let wcls = combat_defs.weapons.class(wid);
                let lv = wcls.base();
                let live_ch = lv.get(K::Channel).or(0.0);
                let in_ch0 = ch0.contains(&li);
                let in_ch1 = ch1.contains(&li);

                if (live_ch as u32) != exp_ch || (exp_ch == 0 && !in_ch0) || (exp_ch == 1 && !in_ch1) {
                    counts.wrong_channels += 1;
                    diff_rows.push(format!(
                        "WRONG_CHANNEL\t{cside}\t{cname}\tslot={slot_i}\tweapon={wname}\texp_ch={exp_ch}\tprep_ch={prep_ch}\tlive_ch={live_ch}\tin_ch0={in_ch0}\tin_ch1={in_ch1}"
                    ));
                }

                // Check WarmUpTime is read onto live weapon level
                if let Some(warmup) = prop_f64_base(raw_w, "WarmUpTime").filter(|&v| v > 0.0) {
                    let got = lv.get(K::WarmUpTime).or(0.0);
                    if !approx_eq(warmup, got) {
                        counts.warmup_ignored += 1;
                        diff_rows.push(format!(
                            "WARMUP_IGNORED\t{cside}\t{cname}\tweapon={wname}\tWarmUpTime:exp={warmup}/got={got}"
                        ));
                    }
                }

                // Check SecondaryOrdnanceName / SecondaryOrdnancePeriod
                let raw_sec_ord = prop_str(raw_w, "SecondaryOrdnanceName").filter(|s| !s.is_empty());
                let raw_sec_period = prop_f64(raw_w, "SecondaryOrdnancePeriod");
                let live_sec = unit_tables
                    .secondary_ordnance
                    .get(wid.0 as usize)
                    .and_then(|levels| levels.first())
                    .and_then(|slot| *slot);
                if raw_sec_ord.is_some() && live_sec.is_none() {
                    counts.secondary_ordnance_missing += 1;
                    diff_rows.push(format!(
                        "SECONDARY_ORDNANCE_MISSING\t{cside}\t{cname}\tweapon={wname}\tSecondaryOrdnanceName={}\tPeriod={:?}",
                        raw_sec_ord.unwrap_or(""),
                        raw_sec_period
                    ));
                }

                // Compare weapon rate/spread/salvo/clip/ammo (base level 0 before any NextCharge)
                let mut w_diffs = Vec::new();
                for (prop, key, default, nullish) in [
                    ("ShotDelay", K::ShotDelay, 0.0, false),
                    ("SalvoCount", K::SalvoCount, 1.0, false),
                    ("SalvoDelay", K::SalvoDelay, 0.0, false),
                    ("InitialSalvoDelay", K::InitialSalvoDelay, 0.0, false),
                    ("ShotsPerSalvo", K::ShotsPerSalvo, 1.0, false),
                    ("YawSpread", K::YawSpread, 0.0, false),
                    ("PitchSpread", K::PitchSpread, 0.0, false),
                    ("StandStillSpread", K::StandStillSpread, 0.0, true),
                    ("StandMoveSpread", K::StandMoveSpread, 0.0, true),
                    ("SpreadPerShot", K::SpreadPerShot, 0.0, false),
                    ("SpreadRecoverRate", K::SpreadRecoverRate, 0.0, false),
                    ("SpreadThreshold", K::SpreadThreshold, 0.0, false),
                    ("SpreadLimit", K::SpreadLimit, 0.0, true),
                    ("RoundsPerClip", K::RoundsPerClip, 0.0, false),
                    ("ReloadTime", K::ReloadTime, 0.0, false),
                    ("ammo", K::Ammo, 0.0, false),
                    ("HeatPerShot", K::HeatPerShot, 0.0, false),
                    ("HeatRecoverRate", K::HeatRecoverRate, 0.0, false),
                    ("HeatThreshold", K::HeatThreshold, 1.0, true),
                    ("MaxPressedTime", K::MaxPressedTime, 0.0, false),
                    ("ShotElevate", K::ShotElevate, 0.0, false),
                ] {
                    if let Some(exp) = prop_f64_base(raw_w, prop) {
                        let got = if nullish { lv.get(key).nn(default) } else { lv.get(key).or(default) };
                        if !approx_eq(exp, got) {
                            w_diffs.push(format!("{prop}:exp={exp}/got={got}"));
                        }
                    }
                }
                if !w_diffs.is_empty() {
                    counts.rate_spread_ammo_diffs += 1;
                    diff_rows.push(format!(
                        "WEAPON_PARAM_DIFF\t{cside}\t{cname}\tweapon={wname}\t{}",
                        w_diffs.join(" ")
                    ));
                }

                // Compare ordnance at point of use (WeaponService -> OrdnanceDef + Swbf2OrdnanceTuning + HitPacket + Explosion).
                // For NextCharge weapons whose flattened `raw_w["ordnance"]` holds the final charge tier,
                // compare against the matching live charge level instead of level 0.
                let raw_ord = raw_w.get("ordnance").filter(|v| v.as_object().is_some());
                let raw_ord_name = raw_ord.and_then(|o| o.get("class")).and_then(Value::as_str).unwrap_or("");
                let base_ord_name = prop_str_base(raw_w, "OrdnanceName").unwrap_or(raw_ord_name);
                let live_level_idx = if !base_ord_name.eq_ignore_ascii_case(raw_ord_name) && wcls.levels.len() > 1 {
                    wcls.levels
                        .iter()
                        .position(|lvl| {
                            lvl.field("ordnance")
                                .get("class")
                                .str()
                                .is_some_and(|c| c.eq_ignore_ascii_case(raw_ord_name))
                        })
                        .unwrap_or(0)
                } else {
                    0
                };
                let svc = unit_tables
                    .services
                    .get(wid.0 as usize)
                    .and_then(|levels| levels.get(live_level_idx));
                if let Some(raw_ord) = raw_ord {
                    let ord_name = raw_ord_name;
                    let ord_base = raw_ord.get("base").and_then(Value::as_str).unwrap_or("");
                    let Some(oid) = svc.and_then(|s| s.ordnance) else {
                        if wbase != "remote" && wbase != "dispenser" && wbase != "detonator" && wbase != "repair" && wbase != "shield" {
                            diff_rows.push(format!(
                                "ORDNANCE_NOT_ADMITTED\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\tbase={ord_base}"
                            ));
                        }
                        continue;
                    };
                    let odef: &OrdnanceDef = &ord_defs.ordnance[oid.0 as usize];
                    let tuning = ord_defs.swbf2_tuning(oid);
                    let hit = unit_tables.hit_policies.get(oid.0 as usize).and_then(|h| *h);

                    // Speed / life / range / gravity / accel / passthrough
                    let mut flight_diffs = Vec::new();
                    if let Some(v) = prop_f64(raw_ord, "Velocity") {
                        let got = odef.velocity.or(0.0);
                        if !approx_eq(v, got) {
                            flight_diffs.push(format!("Vel:exp={v}/got={got}"));
                        }
                    }
                    if let Some(v) = prop_f64(raw_ord, "LifeSpan") {
                        let got = odef.life_span.or(0.0);
                        if !approx_eq(v, got) {
                            flight_diffs.push(format!("Life:exp={v}/got={got}"));
                        }
                    }
                    if let Some(v) = prop_f64(raw_ord, "Range").filter(|&x| x > 0.0) {
                        let got = tuning.and_then(|t| t.range).unwrap_or(0.0);
                        if !approx_eq(v, got) {
                            flight_diffs.push(format!("Range:exp={v}/got={got}"));
                        }
                    }
                    // Gravity only applies to ballistic classes (shell/grenade/sticky) using or_nullish(1.0).
                    if matches!(ord_base, "shell" | "grenade" | "sticky") {
                        if let Some(v) = prop_f64(raw_ord, "Gravity") {
                            let got = odef.gravity.or_nullish(1.0);
                            if !approx_eq(v, got) {
                                flight_diffs.push(format!("Grav:exp={v}/got={got}"));
                            }
                        }
                    }
                    if let Some(v) = prop_f64(raw_ord, "MinSpeed").filter(|&x| x > 0.0) {
                        let got = tuning.and_then(|t| t.min_speed).unwrap_or(0.0);
                        if !approx_eq(v, got) {
                            flight_diffs.push(format!("MinSpeed:exp={v}/got={got}"));
                        }
                    }
                    if let Some(v) = prop_f64(raw_ord, "Acceleration").or_else(|| prop_f64(raw_ord, "acceleration")).filter(|&x| x > 0.0) {
                        let got = tuning.map_or(0.0, |t| t.acceleration);
                        if !approx_eq(v, got) {
                            flight_diffs.push(format!("Accel:exp={v}/got={got}"));
                        }
                    }
                    if prop_f64(raw_ord, "PassThrough").is_some_and(|v| v != 0.0) {
                        let got = tuning.is_some_and(|t| t.pass_through);
                        if !got {
                            flight_diffs.push("PassThrough:exp=true/got=false".into());
                        }
                    }
                    if !flight_diffs.is_empty() {
                        counts.speed_life_range_diffs += 1;
                        diff_rows.push(format!(
                            "ORD_FLIGHT_DIFF\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\t{}",
                            flight_diffs.join(" ")
                        ));
                    }

                    // Damage & falloff (emitterordnance uses ArcDef damage + max_damage rather than HitPacket)
                    let mut dmg_diffs = Vec::new();
                    if ord_base == "emitterordnance" {
                        let lvl = &wcls.levels[live_level_idx];
                        if let Some(exp_d) = prop_f64(raw_ord, "Damage") {
                            if !approx_eq(exp_d, lvl.arc.damage) {
                                dmg_diffs.push(format!("ArcDmg:exp={exp_d}/got={}", lvl.arc.damage));
                            }
                        }
                        if let Some(exp_m) = prop_f64(raw_ord, "MaxDamage") {
                            if !approx_eq(exp_m, lvl.arc.max_damage) {
                                dmg_diffs.push(format!("ArcMaxDmg:exp={exp_m}/got={}", lvl.arc.max_damage));
                            }
                        }
                    } else {
                        let raw_dmg = prop_f64(raw_ord, "MaxDamage").or_else(|| prop_f64(raw_ord, "Damage"));
                        if let Some(exp_dmg) = raw_dmg {
                            let got_ord = odef.damage.or(0.0);
                            let got_hit = hit.map_or(-1.0, |h| h.damage);
                            if !approx_eq(exp_dmg, got_ord) || !approx_eq(exp_dmg, got_hit) {
                                dmg_diffs.push(format!("Dmg:exp={exp_dmg}/ord={got_ord}/hit={got_hit}"));
                            }
                        }
                    }
                    if let Some(df) = prop_f64(raw_ord, "DamageFinalDamage").filter(|&v| v >= 0.0) {
                        let got_df = tuning.and_then(|t| t.damage_final).unwrap_or(-1.0);
                        let exp_del = prop_f64(raw_ord, "DamageTransitionDelay").unwrap_or(0.0);
                        let exp_per = prop_f64(raw_ord, "DamageTransitionPeriod").unwrap_or(0.0);
                        let got_del = tuning.map_or(-1.0, |t| t.damage_transition_delay);
                        let got_per = tuning.map_or(-1.0, |t| t.damage_transition_period);
                        if !approx_eq(df, got_df) || !approx_eq(exp_del, got_del) || !approx_eq(exp_per, got_per) {
                            dmg_diffs.push(format!(
                                "Falloff:exp=({df},{exp_del},{exp_per})/got=({got_df},{got_del},{got_per})"
                            ));
                        }
                    }
                    if !dmg_diffs.is_empty() {
                        counts.damage_or_falloff_diffs += 1;
                        diff_rows.push(format!(
                            "ORD_DAMAGE_DIFF\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\tbase={ord_base}\t{}",
                            dmg_diffs.join(" ")
                        ));
                    }

                    // Per-target scales
                    if let Some(hit) = hit {
                        let mut s_diffs = Vec::new();
                        let hscale = prop_f64(raw_ord, "HealthScale");
                        let ascale = prop_f64(raw_ord, "ArmorScale");
                        for (idx, (key, fallback)) in [
                            ("PersonScale", hscale),
                            ("AnimalScale", hscale),
                            ("DroidScale", hscale),
                            ("VehicleScale", ascale),
                            ("BuildingScale", ascale),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            let exp = prop_f64(raw_ord, key).or(fallback).unwrap_or(1.0);
                            let got = hit.scales[idx];
                            if !approx_eq(exp, got) {
                                s_diffs.push(format!("{key}:exp={exp}/got={got}"));
                            }
                        }
                        let exp_shield = prop_f64(raw_ord, "ShieldScale").unwrap_or(1.0);
                        if !approx_eq(exp_shield, hit.shield) {
                            s_diffs.push(format!("ShieldScale:exp={exp_shield}/got={}", hit.shield));
                        }
                        if !s_diffs.is_empty() {
                            counts.scale_diffs += 1;
                            diff_rows.push(format!(
                                "ORD_SCALE_DIFF\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\tbase={ord_base}\t{}",
                                s_diffs.join(" ")
                            ));
                        }
                    }

                    // Explosions on impact & expire
                    for (raw_keys, live_field, label) in [
                        (&["ExplosionImpact", "ExplosionName", "Explosion"][..], &odef.explosion_impact, "Impact"),
                        (&["ExplosionExpire"][..], &odef.explosion_expire, "Expire"),
                    ] {
                        let raw_exp = raw_keys.iter().find_map(|k| raw_ord.get(k).filter(|v| v.as_object().is_some()));
                        if let Some(rexp) = raw_exp {
                            let exp_dmg = prop_f64(rexp, "Damage").unwrap_or(0.0);
                            let exp_r = prop_f64(rexp, "DamageRadius").unwrap_or(0.0);
                            let exp_ri = prop_f64(rexp, "DamageRadiusInner").unwrap_or(0.0);
                            let exp_ro = prop_f64(rexp, "DamageRadiusOuter").unwrap_or(exp_r);
                            match live_field {
                                Field::Explosion(eid) => {
                                    let ed = &ord_defs.explosion[eid.0 as usize];
                                    let gd = field_num(&ed.damage).unwrap_or(0.0);
                                    let gi = field_num(&ed.damage_radius_inner).unwrap_or(0.0);
                                    let go = field_num(&ed.damage_radius_outer).unwrap_or(0.0);
                                    let blast_id = unit_tables.blasts.get(eid.0 as usize).and_then(|b| *b);
                                    let bp = blast_id.map(|bid| crate::combat::module::blast_packet_in(&mut world.combat, bid));
                                    let bd = bp.map_or(-1.0, |p| p.hit.damage);
                                    if !approx_eq(exp_dmg, gd) || !approx_eq(exp_ri, gi) || !approx_eq(exp_ro, go) || !approx_eq(exp_dmg, bd) {
                                        counts.explosion_diffs += 1;
                                        diff_rows.push(format!(
                                            "EXP_DIFF\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\t{label}\texp=({exp_dmg},{exp_ri},{exp_ro})\tord_exp=({gd},{gi},{go})\tblast_dmg={bd}"
                                        ));
                                    }
                                    if let Some(bp) = bp {
                                        let hscale = prop_f64(rexp, "HealthScale");
                                        let ascale = prop_f64(rexp, "ArmorScale");
                                        let mut bs_diffs = Vec::new();
                                        for (idx, (key, fallback)) in [
                                            ("PersonScale", hscale),
                                            ("AnimalScale", hscale),
                                            ("DroidScale", hscale),
                                            ("VehicleScale", ascale),
                                            ("BuildingScale", ascale),
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        {
                                            let exp = prop_f64(rexp, key).or(fallback).unwrap_or(1.0);
                                            if !approx_eq(exp, bp.hit.scales[idx]) {
                                                bs_diffs.push(format!("{key}:exp={exp}/got={}", bp.hit.scales[idx]));
                                            }
                                        }
                                        let exp_sh = prop_f64(rexp, "ShieldScale").unwrap_or(1.0);
                                        if !approx_eq(exp_sh, bp.hit.shield) {
                                            bs_diffs.push(format!("ShieldScale:exp={exp_sh}/got={}", bp.hit.shield));
                                        }
                                        if !bs_diffs.is_empty() {
                                            counts.explosion_diffs += 1;
                                            diff_rows.push(format!(
                                                "EXP_SCALE_DIFF\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\t{label}\t{}",
                                                bs_diffs.join(" ")
                                            ));
                                        }
                                    }
                                }
                                _ => {
                                    counts.explosion_diffs += 1;
                                    diff_rows.push(format!(
                                        "EXP_MISSING\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\t{label}\texp=({exp_dmg},{exp_ri},{exp_ro})"
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let missing_classes: Vec<String> = side_units
        .iter()
        .flat_map(|(s, u)| u.keys().map(move |c| (s, c)))
        .filter(|(_, c)| !seen_classes.contains(*c))
        .map(|(s, c)| format!("{s}/{c}"))
        .collect();

    eprintln!("\n=== SWBF2 SIM GUNS CENSUS SUMMARY ===");
    eprintln!("classes_seen={}/{} weapons_audited={}", counts.classes_seen, total_expected_classes, counts.weapons_audited);
    eprintln!("missing_weapons={}", counts.missing_weapons);
    eprintln!("wrong_channels={}", counts.wrong_channels);
    eprintln!("warmup_ignored={}", counts.warmup_ignored);
    eprintln!("secondary_ordnance_missing={}", counts.secondary_ordnance_missing);
    eprintln!("rate_spread_ammo_diffs={}", counts.rate_spread_ammo_diffs);
    eprintln!("speed_life_range_diffs={}", counts.speed_life_range_diffs);
    eprintln!("damage_or_falloff_diffs={}", counts.damage_or_falloff_diffs);
    eprintln!("scale_diffs={}", counts.scale_diffs);
    eprintln!("explosion_diffs={}", counts.explosion_diffs);
    eprintln!("unvisited_classes({}): {:?}", missing_classes.len(), missing_classes);
    eprintln!("\n=== DIFF ROWS ({}) ===", diff_rows.len());
    for row in &diff_rows {
        eprintln!("{row}");
    }
}
