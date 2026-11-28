//! End-to-end 2005 infantry & hero hand-weapon presentation, model, muzzle, and audio census (`#[ignore]`).
//!
//! Walks prepared 2005 content under `BFE_SWBF2_PREPARED`, prepares real mission scenes,
//! characters, particle/ordnance batches, first-person views, and audio runtimes, and compares
//! prepared ODF ground truth against the exact values used at point-of-use by our renderer,
//! character attachment/animation, muzzle flash, impact/trail/explosion effects, 1P view, and audio.
//!
//! Run with:
//! `BFE_SWBF2_PREPARED=<path> cargo test -p bfe-client --lib online::swbf2_guns_census -- --ignored --nocapture`

use crate::characters::{assets, Characters};
use crate::local::launch::Prepared;
use crate::online::{combat, first_person2, particles, sound_data_swbf2};
use audio_control::layout::class as ac;
use bfe_content::Value;
use bfe_content_native::loader::Loader;
use bfe_family::GameFamily;
use bfe_presentation::ordnance::style;
use bfe_presentation::ordnance_layout::ordnance_style as s;
use bfe_sim::abi::context::Context;
use bfe_sim::world::admit::mission::{MissionPreferences, MissionSelection};
use bfe_sim::world::admit::{Bots, Options};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn swbf2_root() -> PathBuf {
    std::env::var_os("BFE_SWBF2_PREPARED")
        .map(PathBuf::from)
        .expect("BFE_SWBF2_PREPARED env var must point to prepared 2005 .content dir")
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
    prop_str(val, key)?.trim().parse::<f64>().ok()
}

fn parse_rgba(val: &Value, key: &str) -> Option<[f64; 4]> {
    let mut out = [255.0; 4];
    if let Some(v) = val.get(key) {
        if let Some(arr) = v.as_array() {
            for (i, x) in arr.iter().take(4).enumerate() {
                out[i] = x.as_f64()?;
            }
            return Some(out);
        }
        if let Some(s) = v.as_str() {
            let mut n = 0;
            for (i, tok) in s.split_whitespace().take(4).enumerate() {
                out[i] = tok.parse().ok()?;
                n += 1;
            }
            return (n >= 3).then_some(out);
        }
    }
    let s = prop_str(val, key)?;
    let mut n = 0;
    for (i, tok) in s.split_whitespace().take(4).enumerate() {
        out[i] = tok.parse().ok()?;
        n += 1;
    }
    (n >= 3).then_some(out)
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

fn read_side_units(root: &Path) -> BTreeMap<String, BTreeMap<String, Value>> {
    let mut sides = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(root.join("sides")) else {
        return sides;
    };
    for entry in entries.flatten() {
        let side = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path().join("units.json");
        let Ok(raw) = std::fs::read(&path) else { continue };
        let Ok(doc) = bfe_content::json::parse_bytes(&raw) else { continue };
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

#[test]
#[ignore]
fn swbf2_client_guns_census() {
    let root = swbf2_root();
    let side_units = read_side_units(&root);
    let total_expected: usize = side_units.values().map(BTreeMap::len).sum();
    let fp_manifest: serde_json::Value = std::fs::read(root.join("firstperson/manifest.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(serde_json::Value::Null);
    let fp_classes = fp_manifest["classes"].as_object();

    let missions = discover_missions(&root);
    let mut seen_classes: BTreeSet<String> = BTreeSet::new();
    let mut diff_rows: Vec<String> = Vec::new();

    let mut held_3p_missing = 0usize;
    let mut held_3p_unregistered = 0usize;
    let mut held_3p_untextured = 0usize;
    let mut held_3p_alpha_or_flags = 0usize;
    let mut held_1p_missing = 0usize;
    let mut held_1p_weapon_missing = 0usize;
    let mut held_1p_untextured = 0usize;
    let mut impact_effect_dropped = 0usize;
    let mut impact_case_missed = 0usize;
    let mut trail_missed = 0usize;
    let mut explosion_fx_missed = 0usize;
    let mut texture_missed = 0usize;
    let mut enhanced_color_or_len_diffs = 0usize;
    let mut sniper_rail_overrides = 0usize;
    let mut fire_sound_missing = 0usize;
    let mut reload_sound_missing = 0usize;
    let mut warmup_sound_missing = 0usize;

    for (map, era, mode, side) in &missions {
        if seen_classes.len() >= total_expected {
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
        let ctx = Context::new();
        let Ok((_prepared, journal)) = Prepared::developer_mission_in(
            ctx,
            &root,
            &options,
            &selection,
            MissionPreferences { bots_per_team: Some(0), direct_spawn: false, ..Default::default() },
        ) else {
            continue;
        };
        let Ok(mut content) = Loader::detect(&root).load_scripted_mission(
            &selection.map,
            &journal.resources.query,
            &journal.resources.mission_json,
        ) else {
            continue;
        };
        let Ok(Some(char_assets)) = assets::prepare(&mut content) else {
            continue;
        };
        let fp_prep = first_person2::Prepared::new(&mut content);
        let Ok(mut part_prep) = particles::Prepared::new(&mut content) else {
            continue;
        };
        let sound_prep = sound_data_swbf2::prepare(&content).ok();
        let defs = content.defs().expect("defs");
        let battle_fx = content
            .effects
            .iter()
            .find(|(n, _)| n == "battle")
            .map(|(_, e)| e.handles.clone())
            .unwrap_or_default();
        let ci_fx = |name: &str| {
            battle_fx
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, id)| *id)
        };
        let mut char_by_name: BTreeMap<String, usize> = BTreeMap::new();
        for (mi, m) in char_assets.models.iter().enumerate() {
            char_by_name.insert(m.class.name.to_ascii_lowercase(), mi);
        }

        // Also verify character pose for every newly seen class in this mission via headless Characters.
        let char_models_snapshot: Vec<_> = char_assets
            .models
            .iter()
            .map(|m| {
                let gear_summary: Vec<(usize, usize, usize, Vec<(bool, u32, usize, bool)>)> = m
                    .gear
                    .iter()
                    .map(|g| {
                        let mount_count = g.mounts.len();
                        let parts_count: usize = g.mounts.iter().map(|mt| mt.parts.len()).sum();
                        let part_mats: Vec<(bool, u32, usize, bool)> = g
                            .mounts
                            .iter()
                            .flat_map(|mt| mt.parts.iter())
                            .map(|p| {
                                (
                                    p.material.blend != bfe_content_native::loader::Blend::Opaque,
                                    p.material.flags,
                                    p.geometry.vertices,
                                    p.material.texture.is_some(),
                                )
                            })
                            .collect();
                        (g.registry, mount_count, parts_count, part_mats)
                    })
                    .collect();
                (m.class.name.to_ascii_lowercase(), m.registry, gear_summary)
            })
            .collect();
        let _headless = Characters::headless(char_assets).ok();

        let fp_prep_ok = match &fp_prep {
            Ok(fp) => Some(fp),
            Err(err) => {
                diff_rows.push(format!("FP_PREPARE_ERR\t{map}:{era}:{mode}\t{err}"));
                None
            }
        };

        for class_def in &defs.classes {
            let cname = defs.names.text(class_def.name);
            let cname_lower = cname.to_ascii_lowercase();
            let cside = defs.names.text(class_def.side);
            let Some(raw_unit) = side_units.get(cside).and_then(|u| u.get(&cname_lower)) else {
                continue;
            };
            if !seen_classes.insert(cname_lower.clone()) {
                continue;
            }

            let fp_key = format!("{cside}/{cname_lower}");
            let has_fp_rig = fp_classes
                .and_then(|m| m.get(&fp_key).or_else(|| m.iter().find(|(k, _)| k.eq_ignore_ascii_case(&fp_key)).map(|(_, v)| v)))
                .is_some();
            let class_reg = class_def.registry_id.map_or(0, usize::from);
            let fp_bound = fp_prep_ok.is_some_and(|fp| fp.census_class_bound(class_reg));
            if has_fp_rig && !fp_bound {
                held_1p_missing += 1;
                diff_rows.push(format!(
                    "FP_CLASS_UNBOUND\t{cside}\t{cname}\tmanifest_entry={fp_key}\tclass_reg={class_reg}"
                ));
            }

            let char_model = char_by_name
                .get(&cname_lower)
                .map(|&idx| &char_models_snapshot[idx]);

            let raw_weapons = raw_unit
                .get("weapons")
                .and_then(Value::as_array)
                .map_or(&[][..], |a| a);

            for (wi, raw_w) in raw_weapons.iter().enumerate() {
                let wname = raw_w
                    .get("class")
                    .or_else(|| raw_w.get("weapon"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let wbase = raw_w.get("base").and_then(Value::as_str).unwrap_or("");
                if wbase == "melee" || wbase == "meleethrow" {
                    continue;
                }
                let geom = prop_str(raw_w, "GeometryName").unwrap_or("");
                let hires = prop_str(raw_w, "HighResGeometry").unwrap_or("");
                let is_award = prop_str(raw_w, "MedalsTypeToUnlock").is_some();
                let w_reg = defs
                    .registry
                    .weapons
                    .iter()
                    .position(|n| n.eq_ignore_ascii_case(wname))
                    .map(|i| i + 1);

                // 3P held model check at point of use (`Characters::assets::prepare` -> `Model.gear`)
                if !geom.is_empty() && !is_award {
                    if let Some((_, _, gear)) = char_model {
                        if let Some((reg, mounts, parts, mats)) = gear.get(wi) {
                            if *parts == 0 || *mounts == 0 {
                                held_3p_missing += 1;
                                diff_rows.push(format!(
                                    "HELD_3P_MISSING\t{cside}\t{cname}\tslot={wi}\tweapon={wname}\tgeom={geom}\tmounts={mounts}\tparts={parts}"
                                ));
                            }
                            if *reg == 0 {
                                held_3p_unregistered += 1;
                                diff_rows.push(format!(
                                    "HELD_3P_UNREGISTERED\t{cside}\t{cname}\tslot={wi}\tweapon={wname}\tgeom={geom}\treg=0"
                                ));
                            }
                            for (pi, &(blended, flags, verts, has_tex)) in mats.iter().enumerate() {
                                if !has_tex {
                                    held_3p_untextured += 1;
                                    diff_rows.push(format!(
                                        "HELD_3P_UNTEXTURED\t{cside}\t{cname}\tslot={wi}\tweapon={wname}\tgeom={geom}\tpart={pi}"
                                    ));
                                }
                                if verts == 0 || blended {
                                    held_3p_alpha_or_flags += 1;
                                    diff_rows.push(format!(
                                        "HELD_3P_PART_MAT\t{cside}\t{cname}\tslot={wi}\tweapon={wname}\tgeom={geom}\tpart={pi}\tblended={blended}\tflags={flags}\tverts={verts}"
                                    ));
                                }
                            }
                        } else {
                            held_3p_missing += 1;
                            diff_rows.push(format!(
                                "HELD_3P_NO_GEAR_SLOT\t{cside}\t{cname}\tslot={wi}\tweapon={wname}\tgeom={geom}\tgear_len={}",
                                gear.len()
                            ));
                        }
                    } else {
                        held_3p_missing += 1;
                        diff_rows.push(format!(
                            "HELD_3P_NO_CHAR_MODEL\t{cside}\t{cname}\tslot={wi}\tweapon={wname}\tgeom={geom}\thires={hires}"
                        ));
                    }
                }

                // 1P held model check at point of use (`first_person2::Prepared`)
                if fp_bound && !is_award && (!hires.is_empty() || !geom.is_empty()) {
                    if let (Some(fp), Some(reg_id)) = (fp_prep_ok, w_reg) {
                        match fp.census_weapon_parts(class_reg, reg_id) {
                            Some((parts, textured)) if parts > 0 => {
                                if textured < parts {
                                    held_1p_untextured += parts - textured;
                                    diff_rows.push(format!(
                                        "HELD_1P_UNTEXTURED\t{cside}\t{cname}\tweapon={wname}\thires={hires}\tgeom={geom}\tparts={parts}\ttextured={textured}"
                                    ));
                                }
                            }
                            other => {
                                held_1p_weapon_missing += 1;
                                diff_rows.push(format!(
                                    "HELD_1P_MISSING\t{cside}\t{cname}\tweapon={wname}\thires={hires}\tgeom={geom}\tgot={other:?}"
                                ));
                            }
                        }
                    }
                }

                // Sound check at point of use (`sound_data_swbf2::prepare`)
                let raw_fire_snd = prop_str(raw_w, "FireSound").unwrap_or("");
                let raw_loop_snd = prop_str(raw_w, "FireLoopSound").unwrap_or("");
                let raw_reload_snd = prop_str(raw_w, "ReloadSound").unwrap_or("");
                let raw_warmup_snd = prop_str(raw_w, "WarmUpSound").unwrap_or("");
                if let (Some(sp), Some(reg_id)) = (sound_prep.as_ref(), w_reg) {
                    let cls_id = sp.weapon_classes.get(reg_id - 1).copied().unwrap_or(usize::MAX);
                    let row = sp.runtime.phase.classes.get(cls_id);
                    let swbf2_cls = sp.runtime.phase.swbf2().and_then(|st| st.classes.get(cls_id));
                    if !raw_fire_snd.is_empty() && row.is_none_or(|r| r[ac::FIRE] < 0.0) {
                        fire_sound_missing += 1;
                        diff_rows.push(format!(
                            "SOUND_FIRE_MISSING\t{cside}\t{cname}\tweapon={wname}\tFireSound={raw_fire_snd}\tcls_id={cls_id}\tmission={map}:{era}:{mode}"
                        ));
                    }
                    if !raw_loop_snd.is_empty() && row.is_none_or(|r| r[ac::FIRE_LOOP] < 0.0) {
                        fire_sound_missing += 1;
                        diff_rows.push(format!(
                            "SOUND_LOOP_MISSING\t{cside}\t{cname}\tweapon={wname}\tFireLoopSound={raw_loop_snd}\tcls_id={cls_id}\tmission={map}:{era}:{mode}"
                        ));
                    }
                    if !raw_reload_snd.is_empty() && row.is_none_or(|r| r[ac::RELOAD] < 0.0) {
                        reload_sound_missing += 1;
                        diff_rows.push(format!(
                            "SOUND_RELOAD_MISSING\t{cside}\t{cname}\tweapon={wname}\tReloadSound={raw_reload_snd}\tcls_id={cls_id}\tmission={map}:{era}:{mode}"
                        ));
                    }
                    if !raw_warmup_snd.is_empty() && swbf2_cls.is_none_or(|c| c.warm_up == audio_control::engine::NONE) {
                        warmup_sound_missing += 1;
                        diff_rows.push(format!(
                            "SOUND_WARMUP_MISSING\t{cside}\t{cname}\tweapon={wname}\tWarmUpSound={raw_warmup_snd}\tcls_id={cls_id}\tmission={map}:{era}:{mode}"
                        ));
                    }
                }

                // Ordnance visual style check at point of use (`Combat::new_shared` + `style::row`)
                let Some(raw_ord) = raw_w.get("ordnance").filter(|v| v.as_object().is_some()) else {
                    continue;
                };
                let ord_name = raw_ord.get("class").and_then(Value::as_str).unwrap_or("");
                let ord_base = raw_ord.get("base").and_then(Value::as_str).unwrap_or("");
                let combat_entry = defs
                    .registry
                    .combat
                    .iter()
                    .find(|(n, d)| {
                        n.eq_ignore_ascii_case(ord_name)
                            || d.get("class")
                                .and_then(Value::as_str)
                                .is_some_and(|c| c.eq_ignore_ascii_case(ord_name))
                    })
                    .map(|(_, d)| d);
                let Some(def) = combat_entry else {
                    continue;
                };

                // Check LaserTexture & lightglow batch admission
                let laser_tex = def.get("LaserTexture").and_then(Value::as_str).unwrap_or("");
                if !laser_tex.is_empty() && part_prep.ordnance(laser_tex).is_none() {
                    texture_missed += 1;
                    diff_rows.push(format!(
                        "LASER_TEX_MISSING\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\tLaserTexture={laser_tex}"
                    ));
                }

                // Check ImpactEffect / ImpactEffect* at actual 2005 point of use (`combat::swbf2::hit_groups`)
                let generic_imp = prop_str(raw_ord, "ImpactEffect").unwrap_or("");
                let resolved_imp = combat::swbf2::hit_groups(def, &battle_fx);
                if !generic_imp.is_empty() && ci_fx(generic_imp).is_some() && resolved_imp[0].is_none() {
                    impact_effect_dropped += 1;
                    diff_rows.push(format!(
                        "IMPACT_GENERIC_DROPPED\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\tImpactEffect={generic_imp}\tresolved={resolved_imp:?}"
                    ));
                }
                for (lbl, key, slot) in [
                    ("ImpactEffectTerrain", "ImpactEffectTerrain", 0),
                    ("ImpactEffectStatic", "ImpactEffectStatic", 1),
                    ("ImpactEffectSoft", "ImpactEffectSoft", 2),
                    ("ImpactEffectRigid", "ImpactEffectRigid", 3),
                    ("ImpactEffectWater", "ImpactEffectWater", 4),
                ] {
                    if let Some(fx_name) = def.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        if resolved_imp[slot].is_none() {
                            impact_case_missed += 1;
                            diff_rows.push(format!(
                                "IMPACT_FX_UNRESOLVED\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\t{lbl}={fx_name}\tci_found={}",
                                ci_fx(fx_name).is_some()
                            ));
                        }
                    }
                }
                if let Some(tr) = def.get("TrailEffect").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    if ci_fx(tr).is_none() {
                        trail_missed += 1;
                        diff_rows.push(format!(
                            "TRAIL_FX_UNRESOLVED\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\tTrailEffect={tr}\tci_found=false"
                        ));
                    }
                }
                for (ekey, elbl) in [("ExplosionImpact", "Impact"), ("ExplosionName", "Name"), ("ExplosionExpire", "Expire")] {
                    if let Some(exp_obj) = def.get(ekey).filter(|v| v.as_object().is_some()) {
                        if let Some(efx) = exp_obj.get("Effect").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            if ci_fx(efx).is_none() {
                                explosion_fx_missed += 1;
                                diff_rows.push(format!(
                                    "EXP_FX_UNRESOLVED\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\t{elbl}={efx}\tci_found=false"
                                ));
                            }
                        }
                    }
                }

                // Compare authored LaserWidth/LaserLength/GlowLength/LaserGlowColor/FadeOutTime vs 2005 style::row_swbf2
                let authored_w = prop_f64(raw_ord, "LaserWidth").unwrap_or(0.0);
                let authored_len = prop_f64(raw_ord, "LaserLength").unwrap_or(0.0);
                let authored_glow = prop_f64(raw_ord, "GlowLength").unwrap_or(if authored_len > 0.0 { authored_len * 3.0 } else { 0.0 });
                let authored_fade = prop_f64(raw_ord, "FadeOutTime").unwrap_or(0.0);
                let authored_rgba = parse_rgba(raw_ord, "LaserGlowColor");
                if matches!(ord_base, "bolt" | "laser" | "beam") && (authored_w > 0.0 || authored_len > 0.0) {
                    let look_json = combat::census_authored_look(def);
                    let authored_content: style::Content = serde_json::from_value(look_json).unwrap_or_default();
                    let row = style::row_swbf2(&authored_content, true);
                    let classic_glow = combat::census_color(def, "LaserGlowColor");
                    let look_len = row[s::LOOK_LENGTH];
                    let look_core = row[s::LOOK_CORE];
                    let look_glow = row[s::LOOK_GLOW];
                    let look_rgb = [row[s::LOOK_COLOR], row[s::LOOK_COLOR + 1], row[s::LOOK_COLOR + 2]];
                    if ord_base != "beam" && authored_fade > 0.0 {
                        sniper_rail_overrides += 1;
                        let rail_rgb = combat::census_rail_color(def);
                        diff_rows.push(format!(
                            "SNIPER_RAIL_OVERRIDE\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\tbase={ord_base}\tFadeOutTime={authored_fade}\tLaserW={authored_w}\tLaserL={authored_len}\trail_rgb={rail_rgb:.0?}"
                        ));
                    }
                    let expected_hue = authored_rgba.map(|c| style::sheath(&c));
                    let hue_diff = expected_hue.is_some_and(|exp| {
                        (0..3).any(|k| (exp[k] - look_rgb[k]).abs() > 0.01)
                    });
                    if (authored_len > 0.0 && (look_len - authored_len).abs() > 0.2) || hue_diff {
                        enhanced_color_or_len_diffs += 1;
                        diff_rows.push(format!(
                            "BOLT_SIZE_COLOR\t{cside}\t{cname}\tweapon={wname}\tord={ord_name}\tbase={ord_base}\tLaserW={authored_w:.3}\tLaserL={authored_len:.2}\tGlowL={authored_glow:.2}\tAuthRGBA={authored_rgba:?}\tClassicGlow={classic_glow:.3?}\tEnhLen={look_len:.2}\tEnhCore={look_core:.3}\tEnhGlow={look_glow:.3}\tEnhRGB={look_rgb:.3?}"
                        ));
                    }
                }
            }
        }
    }

    eprintln!("\n=== SWBF2 CLIENT GUNS CENSUS SUMMARY ===");
    eprintln!("classes_seen={}/{}", seen_classes.len(), total_expected);
    eprintln!("held_3p_missing={held_3p_missing} held_3p_unregistered={held_3p_unregistered} held_3p_untextured={held_3p_untextured} held_3p_alpha_or_flags={held_3p_alpha_or_flags}");
    eprintln!("held_1p_unbound_classes={held_1p_missing} held_1p_weapon_missing={held_1p_weapon_missing} held_1p_untextured={held_1p_untextured}");
    eprintln!("laser_texture_missed={texture_missed}");
    eprintln!("impact_generic_dropped={impact_effect_dropped} impact_fx_unresolved={impact_case_missed}");
    eprintln!("trail_fx_unresolved={trail_missed} explosion_fx_unresolved={explosion_fx_missed}");
    eprintln!("sniper_rail_overrides={sniper_rail_overrides} enhanced_bolt_size_color_diffs={enhanced_color_or_len_diffs}");
    eprintln!("sound_fire_or_loop_missing={fire_sound_missing} sound_reload_missing={reload_sound_missing} sound_warmup_missing={warmup_sound_missing}");
    eprintln!("\n=== CLIENT DIFF ROWS ({}) ===", diff_rows.len());
    for row in &diff_rows {
        eprintln!("{row}");
    }
}
