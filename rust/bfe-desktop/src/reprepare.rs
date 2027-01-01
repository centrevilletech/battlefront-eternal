//! Library health checks, beside-and-swap staging, and disk-space planning for
//! verifying, repairing, and re-preparing game content without ever leaving a
//! player without a playable library.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use bfe_content::layout::{family_dir, SWBF2_PREPARE_STATE_FILE};
use bfe_content::prepare::{
    checkout_content_version, prepared_content_current, read_content_version, ContentVersion,
    PrepareState,
};
use bfe_family::GameFamily;
use serde_json::Value;

use crate::archive::hardlink_key;
use crate::busy;
use crate::prepare::PREPARED_OUTPUTS;
use crate::sound_health::{self, Records};
use crate::swbf2_tree::{self, Swbf2Record};

/// Prefix for sibling staging folders created beside a content root during a
/// beside-and-swap re-preparation.
pub const STAGING_PREFIX: &str = ".bfe-reprepare-";

static STAGING_SEQ: AtomicU32 = AtomicU32::new(1);

/// Health of prepared Star Wars: Battlefront (2004) content in a content root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Swbf1ContentState {
    /// No 2004 prepared files or receipt exist in this folder.
    Empty,
    /// Receipt matches current tool generations and every recorded step's
    /// required output files are present and readable on disk.
    Complete {
        enhanced_sound: bool,
        sound_steps: u32,
        add_on_failures: u32,
        game: Option<String>,
    },
    /// Receipt says complete and current, but one or more recorded steps'
    /// output files are missing or empty on disk.
    MissingFiles {
        missing_steps: Vec<String>,
        enhanced_sound: bool,
        game: Option<String>,
    },
    /// 2004 files or a receipt exist, but preparation is incomplete, failed,
    /// unreadable, or from another tool generation.
    Outdated {
        reason: String,
        game: Option<String>,
    },
}

impl Swbf1ContentState {
    /// Whether this 2004 content can be played right now.
    pub fn plays(&self) -> bool {
        matches!(self, Self::Complete { .. })
    }

    /// Whether 2004 is complete and playable, with Enhanced Sound left out.
    pub fn enhanced_sound_off(&self) -> bool {
        matches!(
            self,
            Self::Complete {
                enhanced_sound: false,
                ..
            }
        )
    }

    /// Whether the player can repair or update something wrong in 2004 content.
    pub fn needs_attention(&self) -> bool {
        matches!(self, Self::MissingFiles { .. } | Self::Outdated { .. })
    }

    /// Source `_LVL_PC` path recorded in the receipt, if any.
    pub fn recorded_game(&self) -> Option<&str> {
        match self {
            Self::Complete { game, .. }
            | Self::MissingFiles { game, .. }
            | Self::Outdated { game, .. } => game.as_deref(),
            Self::Empty => None,
        }
    }
}

/// Health of prepared Star Wars: Battlefront II (2005) content in a content root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Swbf2ContentHealth {
    /// Classification from [`swbf2_tree::inspect`].
    pub record: Swbf2Record,
    /// Whether Enhanced Sound is present (true unless receipt says false or
    /// enhanced manifests are missing).
    pub enhanced_sound: bool,
    /// Number of Enhanced Sound steps left out, when recorded.
    pub sound_steps: u32,
    /// Sound banks marked done whose Enhanced Sound manifest is missing on disk.
    pub missing_enhanced_sound: Vec<String>,
    /// `swbf2Version` recorded in `.prepare-swbf2.json`, if readable.
    pub recorded_generation: Option<u32>,
    /// `swbf2` generation expected by the current tools, if readable.
    pub tools_generation: Option<u32>,
    /// Source `_lvl_pc` path recorded in `.prepare-swbf2.json`, if readable.
    pub game: Option<String>,
    /// Number of files listed in the verified `outputs` inventory.
    pub verified_files: u32,
    /// True when legacy generation-14 gameplay JSONs (pre-393 soldier channels
    /// or the four lowercased ODF spellings) can be normalized in place without
    /// needing the original game copy.
    pub needs_canonical_normalize: bool,
}

impl Swbf2ContentHealth {
    /// Whether this 2005 content can be played right now.
    pub fn plays(&self) -> bool {
        self.record.plays()
    }

    /// Whether 2005 is playable with Enhanced Sound turned off.
    pub fn enhanced_sound_off(&self) -> bool {
        self.record.plays() && !self.enhanced_sound
    }

    /// Whether 2005 content has a repairable/upgradable issue or damaged files.
    pub fn needs_attention(&self) -> bool {
        matches!(
            self.record,
            Swbf2Record::Upgradable
                | Swbf2Record::Resumable
                | Swbf2Record::Stale(_)
                | Swbf2Record::Foreign(_)
        ) || !self.missing_enhanced_sound.is_empty()
            || self.needs_canonical_normalize
    }
}

/// Combined health report for both games inside one content root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryHealth {
    pub swbf1: Swbf1ContentState,
    pub swbf2: Swbf2ContentHealth,
}

impl LibraryHealth {
    /// Whether either game is playable in this library.
    pub fn any_playable(&self) -> bool {
        self.swbf1.plays() || self.swbf2.plays()
    }

    /// Whether either game has missing files, an older generation, or a broken tree.
    pub fn any_needs_attention(&self) -> bool {
        self.swbf1.needs_attention() || self.swbf2.needs_attention()
    }

    /// Whether any prepared game is missing Enhanced Sound.
    pub fn any_enhanced_sound_off(&self) -> bool {
        self.swbf1.enhanced_sound_off() || self.swbf2.enhanced_sound_off()
    }
}

fn non_empty_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

fn read_json_object(path: &Path) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&raw).ok()?;
    value.is_object().then_some(value)
}

/// Checks whether a 2004 step listed in `.prepare.json`'s `done` array still has
/// its required output files on disk.
pub fn swbf1_step_outputs_ok(content_dir: &Path, step: &str, check_enhanced_sound: bool) -> bool {
    match step {
        "catalog" | "catalog-update" | "shell" => {
            read_json_object(&content_dir.join("common/shell/shell.json"))
                .and_then(|v| v.get("maps").and_then(Value::as_array).map(|a| !a.is_empty()))
                .unwrap_or(false)
        }
        "common" => read_json_object(&content_dir.join("common/common.json")).is_some(),
        _ if step.starts_with("side:") => {
            let side = &step[5..];
            read_json_object(&content_dir.join("sides").join(side).join("units.json"))
                .and_then(|v| {
                    v.get("units")
                        .and_then(|u| {
                            u.as_array()
                                .map(|a| !a.is_empty())
                                .or_else(|| u.as_object().map(|o| !o.is_empty()))
                        })
                })
                .unwrap_or(false)
        }
        _ if step.starts_with("map:") => {
            let map = &step[4..];
            let dir = content_dir.join("maps").join(map);
            non_empty_file(&dir.join("map.json")) && non_empty_file(&dir.join("geom.bin"))
        }
        _ if step.starts_with("audio:") => {
            if !check_enhanced_sound {
                return true;
            }
            let sub = &step[6..];
            non_empty_file(&content_dir.join("audio/enhanced").join(sub).join("manifest.json"))
        }
        _ => true,
    }
}

/// Inspects prepared 2004 content in `content_dir` against `version` and verifies
/// that the files recorded in `.prepare.json` are actually present on disk.
pub fn inspect_swbf1_content(
    content_dir: &Path,
    version: &ContentVersion,
) -> Swbf1ContentState {
    let receipt_path = content_dir.join(".prepare.json");
    let has_any = receipt_path.exists()
        || content_dir.join("common/common.json").exists()
        || content_dir.join("maps").is_dir()
        || content_dir.join("sides").is_dir();
    if !has_any {
        return Swbf1ContentState::Empty;
    }

    let Some(raw_val) = read_json_object(&receipt_path) else {
        return Swbf1ContentState::Outdated {
            reason: "The 2004 preparation receipt is missing or unreadable.".to_string(),
            game: None,
        };
    };
    let game = raw_val
        .get("game")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);

    let Ok(state) = serde_json::from_value::<PrepareState>(raw_val.clone()) else {
        return Swbf1ContentState::Outdated {
            reason: "The 2004 preparation receipt has an unrecognized format.".to_string(),
            game,
        };
    };

    if !prepared_content_current(Some(&state), version) {
        let reason = if state.complete != Some(true) {
            "The 2004 preparation did not finish.".to_string()
        } else if state.failed.as_ref().is_some_and(|v| !v.is_empty()) {
            "Some parts of the 2004 preparation failed.".to_string()
        } else if state.skipped.as_ref().is_some_and(|v| !v.is_empty()) {
            "Some parts of the 2004 preparation were skipped for missing tools.".to_string()
        } else {
            "Prepared by another version of the tools.".to_string()
        };
        return Swbf1ContentState::Outdated { reason, game };
    }

    let enhanced_sound = state
        .extras
        .as_ref()
        .and_then(|e| e.enhanced_sound)
        != Some(false);
    let sound_steps = state
        .extras
        .as_ref()
        .and_then(|e| e.sound_steps)
        .unwrap_or(0);
    let add_on_failures = raw_val
        .get("addOnFailures")
        .and_then(Value::as_array)
        .map(|a| a.len() as u32)
        .unwrap_or(0);

    let done: Vec<String> = raw_val
        .get("done")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();

    let mut missing_steps = Vec::new();
    for required in ["common", "shell"] {
        if !swbf1_step_outputs_ok(content_dir, required, enhanced_sound) {
            missing_steps.push(required.to_string());
        }
    }
    let mut saw_map = false;
    for step in &done {
        if step.starts_with("map:") {
            saw_map = true;
        }
        if !matches!(step.as_str(), "common" | "shell")
            && !swbf1_step_outputs_ok(content_dir, step, enhanced_sound)
            && !missing_steps.contains(step)
        {
            missing_steps.push(step.clone());
        }
    }
    if !saw_map && !missing_steps.iter().any(|s| s.starts_with("map:")) {
        missing_steps.push("maps".to_string());
    }

    if !missing_steps.is_empty() {
        return Swbf1ContentState::MissingFiles {
            missing_steps,
            enhanced_sound,
            game,
        };
    }

    Swbf1ContentState::Complete {
        enhanced_sound,
        sound_steps,
        add_on_failures,
        game,
    }
}

/// Inspects prepared 2005 content in `content_root` using `swbf2_tree::inspect`
/// and checks Enhanced Sound manifests when Enhanced Sound is enabled.
pub fn inspect_swbf2_content(
    content_root: &Path,
    tools_dir: Option<&Path>,
) -> Swbf2ContentHealth {
    let tools = match swbf2_tree::swbf2_tools(tools_dir) {
        Ok(t) => t,
        Err(why) => {
            return Swbf2ContentHealth {
                record: Swbf2Record::Stale(why),
                enhanced_sound: false,
                sound_steps: 0,
                missing_enhanced_sound: Vec::new(),
                recorded_generation: None,
                tools_generation: None,
                game: None,
                verified_files: 0,
                needs_canonical_normalize: false,
            };
        }
    };
    let tools_generation = Some(tools.generation);
    let tree = match swbf2_tree::locate(content_root) {
        Ok(t) => t,
        Err(why) => {
            return Swbf2ContentHealth {
                record: Swbf2Record::Foreign(why),
                enhanced_sound: false,
                sound_steps: 0,
                missing_enhanced_sound: Vec::new(),
                recorded_generation: None,
                tools_generation,
                game: None,
                verified_files: 0,
                needs_canonical_normalize: false,
            };
        }
    };
    let record = match swbf2_tree::inspect(&tree.dir, &tools, None) {
        Ok(r) => r,
        Err(why) => Swbf2Record::Stale(why),
    };

    let raw = read_json_object(&tree.dir.join(SWBF2_PREPARE_STATE_FILE));
    let recorded_generation = raw
        .as_ref()
        .and_then(|v| v.get("swbf2Version"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let game = raw
        .as_ref()
        .and_then(|v| v.get("game"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let extras = raw.as_ref().and_then(|v| v.get("extras"));
    let enhanced_sound = extras
        .and_then(|e| e.get("enhancedSound"))
        .and_then(Value::as_bool)
        != Some(false);
    let sound_steps = extras
        .and_then(|e| e.get("soundSteps"))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let verified_files = raw
        .as_ref()
        .and_then(|v| v.get("outputs"))
        .and_then(Value::as_object)
        .map(|map| {
            map.values()
                .filter_map(Value::as_array)
                .map(|arr| arr.len() as u32)
                .sum()
        })
        .unwrap_or(0);

    let mut missing_enhanced_sound = Vec::new();
    if record.plays() && enhanced_sound {
        if let Some(done) = raw
            .as_ref()
            .and_then(|v| v.get("done"))
            .and_then(Value::as_array)
        {
            for step in done.iter().filter_map(Value::as_str) {
                if let Some(bank) = step.strip_prefix("audio:") {
                    let manifest = tree
                        .dir
                        .join("audio/enhanced")
                        .join(bank)
                        .join("manifest.json");
                    if !non_empty_file(&manifest) {
                        missing_enhanced_sound.push(bank.to_string());
                    }
                }
            }
        }
    }

    let needs_canonical_normalize =
        record.plays() && swbf2_needs_canonical_normalize(&tree.dir);

    Swbf2ContentHealth {
        record,
        enhanced_sound,
        sound_steps,
        missing_enhanced_sound,
        recorded_generation,
        tools_generation,
        game,
        verified_files,
        needs_canonical_normalize,
    }
}

const LEGACY_ODF_RENAMES: [(&str, &str); 4] = [
    ("acceleration", "Acceleration"),
    ("attachedmesh", "AttachedMesh"),
    ("priority", "Priority"),
    ("transparent", "Transparent"),
];

fn legacy_odf_rename(key: &str) -> Option<&'static str> {
    LEGACY_ODF_RENAMES
        .iter()
        .find_map(|&(from, to)| (key == from).then_some(to))
}

fn rename_properties_list(value: &mut Value) -> bool {
    let Some(arr) = value.as_array_mut() else {
        return false;
    };
    let mut changed = false;
    for pair in arr.iter_mut() {
        if let Some(items) = pair.as_array_mut() {
            if items.len() == 2 {
                if let Some(new_key) = items[0].as_str().and_then(legacy_odf_rename) {
                    items[0] = Value::String(new_key.to_string());
                    changed = true;
                }
            }
        }
    }
    changed
}

fn rename_odf_dict_keys(value: &mut Value) -> bool {
    let Some(map) = value.as_object_mut() else {
        return false;
    };
    let needs = map
        .iter()
        .any(|(k, v)| legacy_odf_rename(k).is_some() && v.is_string());
    if !needs {
        return false;
    }
    let old = std::mem::take(map);
    for (k, v) in old {
        if v.is_string() {
            if let Some(new_key) = legacy_odf_rename(&k) {
                map.insert(new_key.to_string(), v);
                continue;
            }
        }
        map.insert(k, v);
    }
    true
}

fn normalize_weapon_record(weapon: &mut Value) -> bool {
    let mut changed = rename_odf_dict_keys(weapon);
    if let Some(map) = weapon.as_object_mut() {
        if let Some(props) = map.get_mut("properties") {
            changed |= rename_properties_list(props);
        }
        for sub_key in ["ordnance", "secondaryOrdnance", "explosion"] {
            if let Some(sub) = map.get_mut(sub_key) {
                changed |= rename_odf_dict_keys(sub);
                if let Some(sub_map) = sub.as_object_mut() {
                    if let Some(props) = sub_map.get_mut("properties") {
                        changed |= rename_properties_list(props);
                    }
                    if let Some(exp) = sub_map.get_mut("explosion") {
                        changed |= rename_odf_dict_keys(exp);
                        if let Some(exp_props) =
                            exp.as_object_mut().and_then(|m| m.get_mut("properties"))
                        {
                            changed |= rename_properties_list(exp_props);
                        }
                    }
                }
            }
        }
        if let Some(charges) = map.get_mut("charges").and_then(Value::as_array_mut) {
            for ch in charges.iter_mut() {
                changed |= normalize_weapon_record(ch);
            }
        }
    }
    changed
}

#[derive(Clone)]
struct ExpectedSlot {
    slot: i32,
    weapon_section: Option<String>,
    weapon: String,
    channel: i32,
}

fn derive_loadout_channels(props: &[Value], soldier: bool) -> Vec<ExpectedSlot> {
    type WeaponPair = (Option<String>, Option<String>);
    let mut numbered: std::collections::BTreeMap<i32, WeaponPair> =
        std::collections::BTreeMap::new();
    let mut sections: Vec<(String, Vec<WeaponPair>)> = Vec::new();
    let mut in_section = false;
    for pair in props {
        let Some(items) = pair.as_array() else {
            continue;
        };
        if items.len() != 2 {
            continue;
        }
        let (Some(k), Some(v)) = (items[0].as_str(), items[1].as_str()) else {
            continue;
        };
        let kl = k.to_ascii_lowercase();
        if kl == "weaponsection" {
            sections.push((v.to_string(), Vec::new()));
            in_section = true;
        } else if let Some(suffix) = kl.strip_prefix("weaponname") {
            if in_section && suffix.is_empty() {
                if let Some((_, list)) = sections.last_mut() {
                    list.push((Some(v.to_string()), None));
                }
            } else {
                let idx = suffix.parse::<i32>().unwrap_or(0);
                numbered.entry(idx).or_default().0 = Some(v.to_string());
            }
        } else if let Some(suffix) = kl.strip_prefix("weaponchannel") {
            if in_section && suffix.is_empty() {
                if let Some((_, list)) = sections.last_mut() {
                    if let Some(last) = list.last_mut() {
                        last.1 = Some(v.to_string());
                    }
                }
            } else {
                let idx = suffix.parse::<i32>().unwrap_or(0);
                numbered.entry(idx).or_default().1 = Some(v.to_string());
            }
        }
    }
    let parse_ch = |raw: Option<&str>, default: i32| -> i32 {
        let ch = raw
            .filter(|s| !s.is_empty())
            .and_then(|s| s.parse::<f64>().ok())
            .map_or(default, |n| n as i32);
        if soldier {
            if ch == 1 { 1 } else { 0 }
        } else {
            ch
        }
    };
    let mut out = Vec::new();
    for (idx, (weapon, ch)) in numbered {
        if let Some(w) = weapon.filter(|s| !s.is_empty()) {
            out.push(ExpectedSlot {
                slot: idx,
                weapon_section: None,
                weapon: w,
                channel: parse_ch(ch.as_deref(), 0),
            });
        }
    }
    for (sidx, (sec_name, list)) in sections.into_iter().enumerate() {
        let default_ch = if soldier { 0 } else { sidx as i32 };
        for (weapon, ch) in list {
            if let Some(w) = weapon.filter(|s| !s.is_empty()) {
                out.push(ExpectedSlot {
                    slot: (out.len() + 1) as i32,
                    weapon_section: Some(sec_name.clone()),
                    weapon: w,
                    channel: parse_ch(ch.as_deref(), default_ch),
                });
            }
        }
    }
    out
}

fn normalize_units_value(
    data: &mut Value,
    mut channel_fixes: Option<&mut std::collections::BTreeMap<(String, usize), i32>>,
) -> bool {
    let Some(units) = data.get_mut("units").and_then(Value::as_object_mut) else {
        return false;
    };
    let mut changed = false;
    for (unit_key, unit) in units.iter_mut() {
        let Some(umap) = unit.as_object_mut() else {
            continue;
        };
        if let Some(props) = umap.get_mut("properties") {
            changed |= rename_properties_list(props);
        }
        if let Some(exp_props) = umap
            .get_mut("explosion")
            .and_then(Value::as_object_mut)
            .and_then(|m| m.get_mut("properties"))
        {
            changed |= rename_properties_list(exp_props);
        }
        if let Some(sections) = umap.get_mut("vehicleSections").and_then(Value::as_array_mut) {
            for sec in sections.iter_mut() {
                if let Some(sp) = sec.as_object_mut().and_then(|m| m.get_mut("properties")) {
                    changed |= rename_properties_list(sp);
                }
            }
        }
        let soldier = umap
            .get("base")
            .and_then(Value::as_str)
            .is_some_and(|b| b.eq_ignore_ascii_case("soldier"));
        let expected = umap
            .get("properties")
            .and_then(Value::as_array)
            .map(|p| derive_loadout_channels(p, soldier))
            .unwrap_or_default();
        if let Some(weapons) = umap.get_mut("weapons").and_then(Value::as_array_mut) {
            for w in weapons.iter_mut() {
                changed |= normalize_weapon_record(w);
            }
            if !expected.is_empty() {
                let mut used = vec![false; expected.len()];
                for (w_idx, w) in weapons.iter_mut().enumerate() {
                    let Some(wmap) = w.as_object_mut() else {
                        continue;
                    };
                    let wname = wmap
                        .get("weapon")
                        .or_else(|| wmap.get("class"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let wsec = wmap.get("weaponSection").and_then(Value::as_str);
                    let wslot = wmap.get("slot").and_then(Value::as_i64).map(|n| n as i32);
                    let mut matched = None;
                    for (idx, exp) in expected.iter().enumerate() {
                        if used[idx] || !exp.weapon.eq_ignore_ascii_case(&wname) {
                            continue;
                        }
                        if let Some(sec) = wsec {
                            if exp.weapon_section.as_deref() != Some(sec) {
                                continue;
                            }
                        } else if let Some(slot) = wslot {
                            if exp.slot != slot {
                                continue;
                            }
                        }
                        matched = Some(idx);
                        break;
                    }
                    if matched.is_none() {
                        for (idx, exp) in expected.iter().enumerate() {
                            if !used[idx] && exp.weapon.eq_ignore_ascii_case(&wname) {
                                matched = Some(idx);
                                break;
                            }
                        }
                    }
                    if let Some(idx) = matched {
                        used[idx] = true;
                        let want = expected[idx].channel;
                        let have = wmap.get("channel").and_then(Value::as_i64).map(|n| n as i32);
                        if have != Some(want) {
                            wmap.insert("channel".into(), Value::from(want));
                            if let Some(fixes) = channel_fixes.as_deref_mut() {
                                fixes.insert((unit_key.clone(), w_idx), want);
                            }
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    changed
}

fn normalize_classes_value(node: &mut Value) -> bool {
    let mut changed = false;
    match node {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if k == "properties" {
                    changed |= rename_properties_list(v);
                } else {
                    changed |= normalize_classes_value(v);
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                changed |= normalize_classes_value(item);
            }
        }
        _ => {}
    }
    changed
}

struct PythonJsonFormatter;

impl serde_json::ser::Formatter for PythonJsonFormatter {
    fn begin_array_value<W>(&mut self, writer: &mut W, first: bool) -> std::io::Result<()>
    where
        W: ?Sized + std::io::Write,
    {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W>(&mut self, writer: &mut W, first: bool) -> std::io::Result<()>
    where
        W: ?Sized + std::io::Write,
    {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_value<W>(&mut self, writer: &mut W) -> std::io::Result<()>
    where
        W: ?Sized + std::io::Write,
    {
        writer.write_all(b": ")
    }
}

fn serialize_swbf2_json(value: &Value, compact: bool) -> Result<Vec<u8>, String> {
    if compact {
        serde_json::to_vec(value).map_err(|e| format!("could not encode JSON: {e}"))
    } else {
        let mut buf = Vec::new();
        let mut ser = serde_json::Serializer::with_formatter(&mut buf, PythonJsonFormatter);
        serde::Serialize::serialize(value, &mut ser)
            .map_err(|e| format!("could not encode JSON: {e}"))?;
        Ok(buf)
    }
}

/// Minimal byte-span JSON scanner used to patch legacy ODF key spellings,
/// soldier weapon channels, and `vehiclePackSha256` without reordering JSON
/// keys or reformatting floats (preserving exact Python SHA-256 parity).
struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    /// Reads a JSON string token and returns `(inner_start, inner_end)` byte
    /// offsets between its surrounding quotes.
    fn read_string(&mut self) -> Option<(usize, usize)> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let start = self.pos;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'\\' => {
                    self.pos += 2;
                }
                b'"' => {
                    let end = self.pos;
                    self.pos += 1;
                    return Some((start, end));
                }
                _ => self.pos += 1,
            }
        }
        None
    }

    /// Skips one JSON value and returns its `(start, end)` byte span.
    fn skip_value(&mut self) -> Option<(usize, usize)> {
        self.skip_ws();
        let start = self.pos;
        let ch = *self.bytes.get(self.pos)?;
        match ch {
            b'"' => {
                self.read_string()?;
                Some((start, self.pos))
            }
            b'{' => {
                self.pos += 1;
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Some((start, self.pos));
                }
                loop {
                    self.read_string()?;
                    if self.peek() != Some(b':') {
                        return None;
                    }
                    self.pos += 1;
                    self.skip_value()?;
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Some((start, self.pos));
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Some((start, self.pos));
                }
                loop {
                    self.skip_value()?;
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Some((start, self.pos));
                        }
                        _ => return None,
                    }
                }
            }
            _ => {
                while self.pos < self.bytes.len() {
                    match self.bytes[self.pos] {
                        b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n' => break,
                        _ => self.pos += 1,
                    }
                }
                (self.pos > start).then_some((start, self.pos))
            }
        }
    }

    fn slice_str(&self, span: (usize, usize)) -> Option<&'a str> {
        std::str::from_utf8(&self.bytes[span.0..span.1]).ok()
    }
}

fn apply_byte_patches(raw: &[u8], mut patches: Vec<(usize, usize, String)>) -> Vec<u8> {
    patches.sort_by_key(|(start, _, _)| *start);
    let mut out = Vec::with_capacity(raw.len());
    let mut cursor = 0usize;
    for (start, end, replacement) in patches {
        if start < cursor || end > raw.len() {
            continue;
        }
        out.extend_from_slice(&raw[cursor..start]);
        out.extend_from_slice(replacement.as_bytes());
        cursor = end;
    }
    out.extend_from_slice(&raw[cursor..]);
    out
}

fn scan_properties_array(
    cur: &mut JsonCursor<'_>,
    patches: &mut Vec<(usize, usize, String)>,
) -> Option<()> {
    if cur.peek() != Some(b'[') {
        cur.skip_value()?;
        return Some(());
    }
    cur.pos += 1;
    if cur.peek() == Some(b']') {
        cur.pos += 1;
        return Some(());
    }
    loop {
        if cur.peek() == Some(b'[') {
            cur.pos += 1;
            if cur.peek() == Some(b']') {
                cur.pos += 1;
            } else {
                let first_str = if cur.peek() == Some(b'"') {
                    cur.read_string()
                } else {
                    cur.skip_value()?;
                    None
                };
                if cur.peek() == Some(b',') {
                    cur.pos += 1;
                    let second_is_str = cur.peek() == Some(b'"');
                    cur.skip_value()?;
                    let is_pair = cur.peek() == Some(b']');
                    if is_pair {
                        cur.pos += 1;
                        if second_is_str {
                            if let Some((s, e)) = first_str {
                                if let Some(rep) = cur.slice_str((s, e)).and_then(legacy_odf_rename)
                                {
                                    patches.push((s, e, rep.to_string()));
                                }
                            }
                        }
                    } else {
                        while cur.peek() == Some(b',') {
                            cur.pos += 1;
                            cur.skip_value()?;
                        }
                        if cur.peek() != Some(b']') {
                            return None;
                        }
                        cur.pos += 1;
                    }
                } else if cur.peek() == Some(b']') {
                    cur.pos += 1;
                } else {
                    return None;
                }
            }
        } else {
            cur.skip_value()?;
        }
        match cur.peek()? {
            b',' => cur.pos += 1,
            b']' => {
                cur.pos += 1;
                return Some(());
            }
            _ => return None,
        }
    }
}

fn scan_value_for_patches(
    cur: &mut JsonCursor<'_>,
    rename_str_obj_keys: bool,
    channel_fixes: &std::collections::BTreeMap<(String, usize), i32>,
    in_units_root: bool,
    unit_key: Option<&str>,
    weapon_idx: Option<usize>,
    patches: &mut Vec<(usize, usize, String)>,
) -> Option<()> {
    match cur.peek()? {
        b'{' => {
            cur.pos += 1;
            if cur.peek() == Some(b'}') {
                cur.pos += 1;
                return Some(());
            }
            loop {
                let kspan = cur.read_string()?;
                let key = cur.slice_str(kspan).unwrap_or("");
                if cur.peek() != Some(b':') {
                    return None;
                }
                cur.pos += 1;
                let val_first = cur.peek()?;
                if rename_str_obj_keys && val_first == b'"' {
                    if let Some(rep) = legacy_odf_rename(key) {
                        patches.push((kspan.0, kspan.1, rep.to_string()));
                    }
                }
                if key == "properties" && val_first == b'[' {
                    scan_properties_array(cur, patches)?;
                } else if in_units_root && key == "units" && val_first == b'{' {
                    cur.pos += 1;
                    if cur.peek() == Some(b'}') {
                        cur.pos += 1;
                    } else {
                        loop {
                            let uspan = cur.read_string()?;
                            let uname = cur.slice_str(uspan).unwrap_or("").to_string();
                            if cur.peek() != Some(b':') {
                                return None;
                            }
                            cur.pos += 1;
                            scan_value_for_patches(
                                cur,
                                rename_str_obj_keys,
                                channel_fixes,
                                false,
                                Some(&uname),
                                None,
                                patches,
                            )?;
                            match cur.peek()? {
                                b',' => cur.pos += 1,
                                b'}' => {
                                    cur.pos += 1;
                                    break;
                                }
                                _ => return None,
                            }
                        }
                    }
                } else if unit_key.is_some()
                    && weapon_idx.is_none()
                    && key == "weapons"
                    && val_first == b'['
                {
                    cur.pos += 1;
                    if cur.peek() == Some(b']') {
                        cur.pos += 1;
                    } else {
                        let mut idx = 0usize;
                        loop {
                            scan_value_for_patches(
                                cur,
                                rename_str_obj_keys,
                                channel_fixes,
                                false,
                                unit_key,
                                Some(idx),
                                patches,
                            )?;
                            idx += 1;
                            match cur.peek()? {
                                b',' => cur.pos += 1,
                                b']' => {
                                    cur.pos += 1;
                                    break;
                                }
                                _ => return None,
                            }
                        }
                    }
                } else if key == "channel" {
                    let vspan = cur.skip_value()?;
                    if let (Some(ukey), Some(widx)) = (unit_key, weapon_idx) {
                        if let Some(&want) = channel_fixes.get(&(ukey.to_string(), widx)) {
                            patches.push((vspan.0, vspan.1, want.to_string()));
                        }
                    }
                } else {
                    let child_widx = if matches!(key, "ordnance" | "secondaryOrdnance" | "explosion" | "charges") {
                        None
                    } else {
                        weapon_idx
                    };
                    scan_value_for_patches(
                        cur,
                        rename_str_obj_keys,
                        channel_fixes,
                        false,
                        unit_key,
                        child_widx,
                        patches,
                    )?;
                }
                match cur.peek()? {
                    b',' => cur.pos += 1,
                    b'}' => {
                        cur.pos += 1;
                        return Some(());
                    }
                    _ => return None,
                }
            }
        }
        b'[' => {
            cur.pos += 1;
            if cur.peek() == Some(b']') {
                cur.pos += 1;
                return Some(());
            }
            loop {
                scan_value_for_patches(
                    cur,
                    rename_str_obj_keys,
                    channel_fixes,
                    false,
                    unit_key,
                    weapon_idx,
                    patches,
                )?;
                match cur.peek()? {
                    b',' => cur.pos += 1,
                    b']' => {
                        cur.pos += 1;
                        return Some(());
                    }
                    _ => return None,
                }
            }
        }
        _ => {
            cur.skip_value()?;
            Some(())
        }
    }
}

fn patch_swbf2_json_bytes(
    raw: &[u8],
    kind: NormalizeKind,
    channel_fixes: &std::collections::BTreeMap<(String, usize), i32>,
    expected: &Value,
) -> Option<Vec<u8>> {
    let mut cur = JsonCursor::new(raw);
    let mut patches = Vec::new();
    let is_units = matches!(kind, NormalizeKind::Units);
    scan_value_for_patches(
        &mut cur,
        is_units,
        channel_fixes,
        is_units,
        None,
        None,
        &mut patches,
    )?;
    if patches.is_empty() {
        return None;
    }
    let patched = apply_byte_patches(raw, patches);
    let reparsed: Value = serde_json::from_slice(&patched).ok()?;
    (&reparsed == expected).then_some(patched)
}

fn patch_top_level_string_field(raw: &[u8], field: &str, new_val: &str) -> Option<Vec<u8>> {
    let mut cur = JsonCursor::new(raw);
    if cur.peek() != Some(b'{') {
        return None;
    }
    cur.pos += 1;
    if cur.peek() == Some(b'}') {
        return None;
    }
    loop {
        let kspan = cur.read_string()?;
        let key = cur.slice_str(kspan).unwrap_or("");
        if cur.peek() != Some(b':') {
            return None;
        }
        cur.pos += 1;
        if key == field {
            let vspan = cur.read_string()?;
            if &raw[vspan.0..vspan.1] == new_val.as_bytes() {
                return None;
            }
            return Some(apply_byte_patches(
                raw,
                vec![(vspan.0, vspan.1, new_val.to_string())],
            ));
        }
        cur.skip_value()?;
        match cur.peek()? {
            b',' => cur.pos += 1,
            b'}' => return None,
            _ => return None,
        }
    }
}

static ATOMIC_TMP_SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

fn atomic_replace_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("missing parent for {}", path.display()))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.json");
    let stamp = ATOMIC_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.{}.{stamp}.tmp", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
    if let Err(err) = busy::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("could not replace {}: {err}", path.display()));
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Clone, Copy)]
enum NormalizeKind {
    Units,
    Classes,
    Vehicles,
}

fn swbf2_normalize_targets(swbf2_dir: &Path) -> Vec<(PathBuf, String, NormalizeKind)> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(swbf2_dir.join("sides")) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().to_str().map(String::from))
            .collect();
        names.sort();
        for side in names {
            let dir = swbf2_dir.join("sides").join(&side);
            let units = dir.join("units.json");
            if units.is_file() {
                out.push((units, format!("sides/{side}/units.json"), NormalizeKind::Units));
            }
            let classes = dir.join("classes.json");
            if classes.is_file() {
                out.push((
                    classes,
                    format!("sides/{side}/classes.json"),
                    NormalizeKind::Classes,
                ));
            }
        }
    }
    if let Ok(entries) = fs::read_dir(swbf2_dir.join("maps")) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().to_str().map(String::from))
            .collect();
        names.sort();
        for map in names {
            let dir = swbf2_dir.join("maps").join(&map);
            let classes = dir.join("classes.json");
            if classes.is_file() {
                out.push((
                    classes,
                    format!("maps/{map}/classes.json"),
                    NormalizeKind::Classes,
                ));
            }
            let vehicles = dir.join("vehicles/vehicles.json");
            if vehicles.is_file() {
                out.push((
                    vehicles,
                    format!("maps/{map}/vehicles/vehicles.json"),
                    NormalizeKind::Vehicles,
                ));
            }
        }
    }
    out
}

/// Returns true when any gameplay JSON under `swbf2_dir` still carries legacy
/// generation-14 soldier weapon channels or the four lowercased ODF spellings.
pub fn swbf2_needs_canonical_normalize(swbf2_dir: &Path) -> bool {
    for (path, _, kind) in swbf2_normalize_targets(swbf2_dir) {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let dirty = match kind {
            NormalizeKind::Units => normalize_units_value(&mut val, None),
            NormalizeKind::Classes | NormalizeKind::Vehicles => normalize_classes_value(&mut val),
        };
        if dirty {
            return true;
        }
    }
    false
}

/// Normalizes a prepared 2005 tree inside `content_root` onto canonical
/// generation-15 gameplay JSONs without needing the original game copy.
///
/// Every changed file is written to a sibling temp file and atomically renamed
/// over the target so hard links from imported packs are never mutated in
/// place. Original JSON key order and float formatting are preserved via
/// byte-span patching so `vehicles/vehicles.json` keeps the exact same raw
/// SHA-256 (`vehiclePackSha256` in `map.json`) as Python preparation. Returns
/// the number of files rewritten (0 if already canonical).
pub fn normalize_swbf2_library_in_place(content_root: &Path) -> Result<usize, String> {
    let Ok(tree) = swbf2_tree::locate(content_root) else {
        return Ok(0);
    };
    let swbf2_dir = tree.dir;
    let mut size_updates: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut rewritten = 0usize;

    for (path, rel, kind) in swbf2_normalize_targets(&swbf2_dir) {
        let Ok(raw) = fs::read(&path) else {
            continue;
        };
        let Ok(mut val) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        let mut channel_fixes: std::collections::BTreeMap<(String, usize), i32> =
            std::collections::BTreeMap::new();
        let dirty = match kind {
            NormalizeKind::Units => normalize_units_value(&mut val, Some(&mut channel_fixes)),
            NormalizeKind::Classes | NormalizeKind::Vehicles => normalize_classes_value(&mut val),
        };
        if !dirty {
            continue;
        }
        let compact = matches!(kind, NormalizeKind::Vehicles);
        let encoded = match patch_swbf2_json_bytes(&raw, kind, &channel_fixes, &val) {
            Some(patched) => patched,
            None => serialize_swbf2_json(&val, compact)?,
        };
        atomic_replace_bytes(&path, &encoded)?;
        rewritten += 1;
        if encoded.len() != raw.len() {
            size_updates.insert(rel.clone(), encoded.len());
        }
        if matches!(kind, NormalizeKind::Vehicles) {
            if let Some(map_dir) = path.parent().and_then(Path::parent) {
                let map_json = map_dir.join("map.json");
                if let Ok(mraw) = fs::read(&map_json) {
                    if let Ok(mut mval) = serde_json::from_slice::<Value>(&mraw) {
                        if let Some(mmap) = mval.as_object_mut() {
                            if mmap.contains_key("vehiclePackSha256") {
                                let new_sha = sha256_hex(&encoded);
                                if mmap.get("vehiclePackSha256").and_then(Value::as_str)
                                    != Some(new_sha.as_str())
                                {
                                    let menc = match patch_top_level_string_field(
                                        &mraw,
                                        "vehiclePackSha256",
                                        &new_sha,
                                    ) {
                                        Some(patched) => patched,
                                        None => {
                                            mmap.insert(
                                                "vehiclePackSha256".into(),
                                                Value::String(new_sha),
                                            );
                                            serialize_swbf2_json(&mval, false)?
                                        }
                                    };
                                    atomic_replace_bytes(&map_json, &menc)?;
                                    rewritten += 1;
                                    if menc.len() != mraw.len() {
                                        if let Ok(mrel) = map_json.strip_prefix(&swbf2_dir) {
                                            size_updates.insert(
                                                mrel.to_string_lossy().replace('\\', "/"),
                                                menc.len(),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if !size_updates.is_empty() {
        let receipt_path = swbf2_dir.join(SWBF2_PREPARE_STATE_FILE);
        if let Ok(rraw) = fs::read(&receipt_path) {
            if let Ok(mut rval) = serde_json::from_slice::<Value>(&rraw) {
                let mut receipt_changed = false;
                if let Some(outputs) = rval.get_mut("outputs").and_then(Value::as_object_mut) {
                    for entries in outputs.values_mut() {
                        if let Some(list) = entries.as_array_mut() {
                            for entry in list.iter_mut() {
                                if let Some(pair) = entry.as_array_mut() {
                                    if pair.len() >= 2 {
                                        if let Some(new_len) = pair[0]
                                            .as_str()
                                            .and_then(|p| size_updates.get(p).copied())
                                        {
                                            pair[1] = Value::from(new_len);
                                            receipt_changed = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if receipt_changed {
                    let renc = serialize_swbf2_json(&rval, false)?;
                    atomic_replace_bytes(&receipt_path, &renc)?;
                }
            }
        }
    }

    Ok(rewritten)
}

/// Inspects both games inside `content_root`.
pub fn inspect_library(content_root: &Path, tools_dir: Option<&Path>) -> LibraryHealth {
    let version = match tools_dir {
        Some(dir) => read_content_version(dir).or_else(|_| checkout_content_version()),
        None => checkout_content_version(),
    };
    let swbf1 = match version {
        Ok(ver) => inspect_swbf1_content(content_root, &ver),
        Err(why) => Swbf1ContentState::Outdated {
            reason: why,
            game: None,
        },
    };
    let swbf2 = inspect_swbf2_content(content_root, tools_dir);
    LibraryHealth { swbf1, swbf2 }
}

/// How a preparation step uses disk space relative to the current library.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RebuildMode {
    /// Writes into a fresh sibling folder beside the live library, swaps it in
    /// once complete and verified, and deletes the old copy before the next game
    /// begins. Never leaves the player without a playable library on cancel.
    BesideAndSwap { existing_bytes: f64 },
    /// Updates or repairs the live folder in place (for example adding Enhanced
    /// Sound or repairing missing steps).
    InPlace { extra_bytes: f64 },
}

/// One game's space requirement in a queued preparation or repair.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpaceRequest {
    pub family: GameFamily,
    pub needed_bytes: f64,
    pub mode: RebuildMode,
}

/// Computes the peak extra free bytes needed on the content drive before
/// starting `requests` in order.
///
/// For sequential beside-and-swap rebuilds, each completed game swaps in and
/// frees its previous copy before the next game starts, so peak usage stays
/// bounded by the largest single game plus any net growth of earlier games.
pub fn peak_bytes_needed(requests: &[SpaceRequest]) -> f64 {
    let mut net_used = 0.0_f64;
    let mut peak = 0.0_f64;
    for req in requests {
        match req.mode {
            RebuildMode::BesideAndSwap { existing_bytes } => {
                let need = req.needed_bytes.max(0.0);
                peak = peak.max(net_used + need);
                let freed = existing_bytes.max(0.0).min(need);
                net_used = (net_used + need - freed).max(0.0);
            }
            RebuildMode::InPlace { extra_bytes } => {
                let extra = extra_bytes.max(0.0);
                net_used += extra;
                peak = peak.max(net_used);
            }
        }
    }
    peak
}

/// Estimates bytes currently occupied on disk by `family` under `content_root`,
/// deduplicating hard links so 2005 shared audio and scripts are counted once.
pub fn existing_family_bytes(content_root: &Path, family: GameFamily) -> f64 {
    let mut seen = BTreeSet::new();
    let mut total = 0.0_f64;
    match family {
        GameFamily::Swbf1 => {
            for entry in PREPARED_OUTPUTS {
                sum_tree_bytes(&content_root.join(entry), &mut seen, &mut total);
            }
        }
        GameFamily::Swbf2 => {
            sum_tree_bytes(&family_dir(content_root, family), &mut seen, &mut total);
        }
    }
    total
}

fn sum_tree_bytes(path: &Path, seen: &mut BTreeSet<String>, total: &mut f64) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_file() {
        if let Some(key) = hardlink_key(path, &meta) {
            if !seen.insert(format!("{key:?}")) {
                return;
            }
        }
        *total += meta.len() as f64;
    } else if meta.is_dir() {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            sum_tree_bytes(&entry.path(), seen, total);
        }
    }
}

/// The folder staging folders of `content_root` go in: beside the folder it physically is, so a
/// staged library and the live one are on one drive and swap by renaming. A content folder reached
/// through a junction or a link to another drive staged on the drive the link is on, and the swap
/// at the end of a whole preparation failed ("not the same device").
fn staging_parent(content_root: &Path) -> Option<PathBuf> {
    match fs::canonicalize(content_root) {
        Ok(physical) => swbf2_tree::simplify(physical).parent().map(Path::to_path_buf),
        Err(_) => content_root.parent().map(Path::to_path_buf),
    }
}

/// Creates a fresh sibling staging folder beside `content_root` (on the same
/// filesystem, outside any prepared tree) for a beside-and-swap re-preparation.
pub fn create_staging_dir(content_root: &Path, family: GameFamily) -> Result<PathBuf, String> {
    // A library at the top of a drive plays, but has no folder beside it to rebuild in: said
    // before anything is done, with what to choose instead.
    let parent = staging_parent(content_root).ok_or_else(|| {
        format!(
            "Your game library is the top of a drive ({0}), and a rebuild prepares the new library in a folder beside the old one, which the top of a drive does not have. Nothing was changed. Move the library into a folder on that drive, for example {1}, choose that folder with CHOOSE GAME FOLDER in YOUR GAME CONTENT, and rebuild from there.",
            content_root.display(),
            content_root.join("Battlefront Eternal").display()
        )
    })?;
    let parent = parent.as_path();
    fs::create_dir_all(parent)
        .map_err(|e| format!("Could not prepare staging parent {}: {e}", parent.display()))?;
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = parent.join(format!("{STAGING_PREFIX}{}-{pid}-{seq}", family.as_str()));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "Could not create staging folder {}: {e}",
                    dir.display()
                ))
            }
        }
    }
    Err("Could not allocate a unique staging folder.".to_string())
}

/// The record a re-preparation writes in its staging folder once every core step is done: the
/// game plays from what is in it. No cleanup removes such a folder; the next start finishes it
/// (the core recorded as complete, the optional work left for later) and swaps it in.
pub const CORE_DONE_FILE: &str = ".bfe-core-done.json";
/// How many starts may try to finish a staging folder whose core is done before it is given up
/// (one whose finishing keeps failing would otherwise be tried at every start).
pub const CORE_DONE_TRIES: u32 = 3;

/// What [`CORE_DONE_FILE`] records.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CoreDone {
    /// The game the staging folder prepares (`swbf1`, `swbf2`).
    pub family: String,
    /// The copy of the game it is prepared from.
    pub game: String,
    /// The library it is swapped into.
    pub target: String,
    /// Starts that have tried to finish it.
    #[serde(default)]
    pub tries: u32,
}

/// Records in `stage_dir` that its core is done ([`CORE_DONE_FILE`]).
pub fn mark_core_done(stage_dir: &Path, family: GameFamily, game: &Path, target: &Path) -> std::io::Result<()> {
    let record = CoreDone {
        family: family.as_str().to_string(),
        game: game.to_string_lossy().into_owned(),
        target: target.to_string_lossy().into_owned(),
        tries: 0,
    };
    let body = serde_json::to_vec(&record).map_err(std::io::Error::other)?;
    let temp = stage_dir.join(format!("{CORE_DONE_FILE}.tmp"));
    fs::write(&temp, body)?;
    busy::rename(&temp, &stage_dir.join(CORE_DONE_FILE))
}

/// The record of a staging folder whose core is done, if it has one that reads.
pub fn core_done(stage_dir: &Path) -> Option<CoreDone> {
    serde_json::from_slice(&fs::read(stage_dir.join(CORE_DONE_FILE)).ok()?).ok()
}

/// The staging folders beside `content_root` whose core is done and that are not in use (no
/// preparation holds their lock), oldest name first, each with its record. Each call counts a
/// try; one tried [`CORE_DONE_TRIES`] times loses its record (and the next cleanup removes it).
pub fn take_finished_cores(content_root: &Path) -> Vec<(PathBuf, CoreDone)> {
    let Some(parent) = staging_parent(content_root) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut found: Vec<(PathBuf, CoreDone)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(STAGING_PREFIX))
                && path.is_dir()
                && !staging_in_use(path)
        })
        .filter_map(|path| core_done(&path).map(|record| (path, record)))
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
        .into_iter()
        .filter_map(|(path, mut record)| {
            if record.tries >= CORE_DONE_TRIES {
                let _ = fs::remove_file(path.join(CORE_DONE_FILE));
                return None;
            }
            record.tries += 1;
            let body = serde_json::to_vec(&record).ok()?;
            fs::write(path.join(CORE_DONE_FILE), body).ok()?;
            Some((path, record))
        })
        .collect()
}

/// Removes `stage_dir` unless its core is done ([`CORE_DONE_FILE`]): a folder the game could
/// play from is never thrown away. Whether it was removed.
pub fn discard_staging(stage_dir: &Path) -> bool {
    if stage_dir.join(CORE_DONE_FILE).is_file() {
        eprintln!("game content: kept {} (its core is done; the next start finishes it)", stage_dir.display());
        return false;
    }
    discard_with_records(stage_dir, sound_health::records_dir().as_deref())
}

/// Removes `stage_dir` and the tools' records in `records` of the sound verified in it.
fn discard_with_records(stage_dir: &Path, records: Option<&Path>) -> bool {
    let keys = [GameFamily::Swbf1, GameFamily::Swbf2].map(|family| sound_health::key(&family_dir(stage_dir, family)));
    let removed = busy::remove_dir_all(stage_dir).is_ok();
    if let Some(records) = records.filter(|folder| removed && folder.is_dir()).and_then(|folder| Records::hold(folder).ok()) {
        keys.iter().flatten().for_each(|key| records.forget(key));
    }
    removed
}

fn staging_in_use(path: &Path) -> bool {
    [path.join(".prepare.lock"), path.join("swbf2/.content/.prepare.lock")]
        .iter()
        .any(|lock| is_lock_held(lock))
}

/// Removes leftover staging folders from interrupted or cancelled re-preparations
/// in `content_root`'s parent directory. Active runs whose `.prepare.lock` is
/// held are left untouched, and so is any whose core is done ([`CORE_DONE_FILE`]).
pub fn cleanup_stale_staging(content_root: &Path) {
    let Some(parent) = staging_parent(content_root) else {
        return;
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(STAGING_PREFIX) || !path.is_dir() {
            continue;
        }
        if staging_in_use(&path) {
            continue;
        }
        discard_staging(&path);
    }
}

/// Whether a preparation holds the lock file at `path`. On Windows the tools and the 2005 tree
/// lock one or two bytes of it: a lock of the whole file overlaps them and is refused the same way.
fn is_lock_held(path: &Path) -> bool {
    let Ok(file) = fs::OpenOptions::new().read(true).open(path) else {
        return false;
    };
    matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock))
}

/// Verifies a staged preparation in `stage_dir` and atomically swaps it into
/// `content_root` for `family`, leaving the other game untouched.
///
/// If verification fails, `content_root` is untouched and an error is returned.
/// If moving any new entry into `content_root` fails, all previously moved
/// entries are rolled back from the backup folder so the old library stays
/// playable. On success, `stage_dir` (and the old copy) is removed to free disk
/// space immediately.
pub fn commit_staged_family(
    stage_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    tools_dir: Option<&Path>,
) -> Result<(), String> {
    commit_staged_with_record(stage_dir, content_root, family, tools_dir, sound_health::records_dir().as_deref())
}

/// [`commit_staged_family`], the tools' records of verified sound being in `records`: the staged
/// folder's becomes the library's with the swap, and only then.
fn commit_staged_with_record(
    stage_dir: &Path,
    content_root: &Path,
    family: GameFamily,
    tools_dir: Option<&Path>,
    records: Option<&Path>,
) -> Result<(), String> {
    let staged = match family {
        GameFamily::Swbf1 => verify_staged_swbf1(stage_dir, tools_dir),
        GameFamily::Swbf2 => verify_staged_swbf2(stage_dir, tools_dir),
    }?;
    // Where the library is going to be. The 2004 one is moved into the folder that is there, wherever
    // that really is; the 2005 one takes the place of its folder, also of one that is a link.
    let holder = if family == GameFamily::Swbf1 { content_root.to_path_buf() } else { content_root.join(family.as_str()) };
    let place = fs::create_dir_all(&holder)
        .and_then(|()| fs::canonicalize(&holder))
        .map(|at| if family == GameFamily::Swbf1 { at } else { at.join(".content") })
        .map_err(|e| format!("Could not create {}: {e}", holder.display()))?;
    // Held from the note to the record, so no other move and no tool comes between: what it finds in
    // the library's place is then all the old library's or all the new one's.
    let held = records.map(Records::hold).transpose().map_err(|e| {
        let why = if e.kind() == std::io::ErrorKind::TimedOut {
            "Another program is still working on this computer's game sound".to_string()
        } else {
            format!("Could not use the records of this computer's game sound in {} ({e})", records.unwrap_or(stage_dir).display())
        };
        format!("{why}. Your existing library was kept.")
    })?;
    let target = records.and_then(|_| sound_health::key_of(&place));
    // Noted in the staged folder, so it holds from the moment that is the library.
    let note = match &target {
        Some(target) => sound_health::offer(&staged, target)
            .map_err(|e| format!("Could not note the prepared content's sound record ({e}). Your existing library was kept."))?,
        None => None,
    };
    let live = family_dir(content_root, family);
    // A record the library now replaced was itself still to be given. Not one its note gives another
    // library, of which it is a copy.
    let unfinished = sound_health::offered(&live).filter(|old| Some(&old.target) == target.as_ref());
    match family {
        GameFamily::Swbf1 => swap_in_swbf1(stage_dir, content_root),
        GameFamily::Swbf2 => swap_in_swbf2(stage_dir, &staged, &live),
    }?;
    if let (Some(held), Some(note)) = (held, note) {
        held.accept(&live, &note);
        if let Some(old) = unfinished.filter(|old| old.record != note.record && old.record != note.target) {
            held.forget(&old.record);
        }
    }
    let _ = busy::remove_dir_all(stage_dir);
    Ok(())
}

/// Every 2004 top-level entry (`swbf2/` is never touched), in the order a rebuild's are moved into
/// place; the old ones are moved aside in the opposite one. The sound comes after `.locks`, which has
/// the note naming its record when there is no Enhanced sound to have it (`sound_health::NOTES`), and
/// goes before it, so a folder's sound is never there without its note. The receipt comes after what
/// it lists.
const SWBF1_ENTRIES: &[&str] = &[".locks", "maps", "sides", "common", "audio", ".prepare.json", ".prepare.lock"];

/// The order the old entries are moved aside in.
fn swbf1_aside() -> impl Iterator<Item = &'static &'static str> {
    SWBF1_ENTRIES.iter().rev()
}

/// The staged 2004 folder, when it is complete.
fn verify_staged_swbf1(stage_dir: &Path, tools_dir: Option<&Path>) -> Result<PathBuf, String> {
    let version = match tools_dir {
        Some(dir) => read_content_version(dir)?,
        None => checkout_content_version()?,
    };
    match inspect_swbf1_content(stage_dir, &version) {
        Swbf1ContentState::Complete { .. } => Ok(stage_dir.to_path_buf()),
        Swbf1ContentState::MissingFiles { missing_steps, .. } => {
            Err(format!(
                "Prepared 2004 content is missing expected files ({}). Your existing library was kept.",
                missing_steps.join(", ")
            ))
        }
        Swbf1ContentState::Outdated { reason, .. } => Err(format!(
            "Prepared 2004 content could not be verified ({reason}). Your existing library was kept."
        )),
        Swbf1ContentState::Empty => {
            Err("Prepared 2004 content was empty. Your existing library was kept.".to_string())
        }
    }
}

fn swap_in_swbf1(stage_dir: &Path, content_root: &Path) -> Result<(), String> {
    let backup_dir = stage_dir.join(".old-backup");
    fs::create_dir_all(&backup_dir)
        .map_err(|e| format!("Could not prepare backup folder: {e}"))?;

    let mut backed_up: Vec<&str> = Vec::new();
    for entry in swbf1_aside() {
        let live = content_root.join(entry);
        if live.exists() {
            let saved = backup_dir.join(entry);
            if let Err(err) = busy::rename(&live, &saved) {
                for done in backed_up.iter().rev() {
                    let _ = busy::rename(&backup_dir.join(done), &content_root.join(done));
                }
                return Err(format!(
                    "Could not move previous 2004 {entry} aside ({err}). Your existing library was kept."
                ));
            }
            backed_up.push(entry);
        }
    }

    let mut installed: Vec<&str> = Vec::new();
    for entry in SWBF1_ENTRIES {
        let fresh = stage_dir.join(entry);
        if fresh.exists() {
            let live = content_root.join(entry);
            if let Err(err) = busy::rename(&fresh, &live) {
                for done in installed.iter().rev() {
                    let _ = busy::rename(&content_root.join(done), &stage_dir.join(done));
                }
                for done in backed_up.iter().rev() {
                    let _ = busy::rename(&backup_dir.join(done), &content_root.join(done));
                }
                return Err(format!(
                    "Could not install prepared 2004 {entry} ({err}). Your existing library was restored."
                ));
            }
            installed.push(entry);
        }
    }
    Ok(())
}

/// The staged 2005 folder, when it is complete.
fn verify_staged_swbf2(stage_dir: &Path, tools_dir: Option<&Path>) -> Result<PathBuf, String> {
    let tools = swbf2_tree::swbf2_tools(tools_dir)?;
    let staged_tree = swbf2_tree::locate(stage_dir)?;
    match swbf2_tree::inspect(&staged_tree.dir, &tools, None)? {
        Swbf2Record::Complete => Ok(staged_tree.dir),
        other => Err(format!(
            "Prepared 2005 content could not be verified ({}). Your existing library was kept.",
            other.reason()
        )),
    }
}

fn swap_in_swbf2(stage_dir: &Path, staged: &Path, live_dir: &Path) -> Result<(), String> {
    let backup_dir = stage_dir.join(".old-swbf2");

    let had_live = live_dir.exists();
    if had_live {
        busy::rename(live_dir, &backup_dir).map_err(|e| {
            format!(
                "Could not move previous 2005 content aside ({e}). Your existing library was kept."
            )
        })?;
    }

    if let Err(err) = busy::rename(staged, live_dir) {
        if had_live {
            let _ = busy::rename(&backup_dir, live_dir);
        }
        return Err(format!(
            "Could not install prepared 2005 content ({err}). Your existing library was restored."
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_root(tag: &str) -> PathBuf {
        let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "bfe-reprep-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_invented_swbf1(dir: &Path, ver: &ContentVersion, enhanced: bool) {
        fs::create_dir_all(dir.join("common/shell")).unwrap();
        fs::create_dir_all(dir.join("sides/qq")).unwrap();
        fs::create_dir_all(dir.join("maps/zz1")).unwrap();
        fs::write(dir.join("common/common.json"), r#"{"shared":true}"#).unwrap();
        fs::write(
            dir.join("common/shell/shell.json"),
            r#"{"maps":[{"id":"zz1"}]}"#,
        )
        .unwrap();
        fs::write(
            dir.join("sides/qq/units.json"),
            r#"{"units":["qq_trooper"]}"#,
        )
        .unwrap();
        fs::write(dir.join("maps/zz1/map.json"), r#"{"name":"zz1"}"#).unwrap();
        fs::write(dir.join("maps/zz1/geom.bin"), b"invented-mesh-bytes").unwrap();
        let mut done = vec!["catalog", "side:qq", "common", "shell", "map:zz1", "catalog-update"];
        if enhanced {
            fs::create_dir_all(dir.join("audio/enhanced/zz1a")).unwrap();
            fs::write(
                dir.join("audio/enhanced/zz1a/manifest.json"),
                r#"{"streams":1}"#,
            )
            .unwrap();
            done.push("audio:zz1a");
        }
        let receipt = json!({
            "version": ver.state,
            "mapImportVersion": ver.maps,
            "muzzleVersion": ver.sides,
            "commonVersion": ver.common,
            "game": "/opt/example/game2004/GameData/Data/_LVL_PC",
            "done": done,
            "addOns": [],
            "failed": [],
            "skipped": [],
            "complete": true,
            "extras": {
                "enhancedSound": enhanced,
                "soundSteps": if enhanced { 0 } else { 1 }
            },
            "addOnFailures": []
        });
        fs::write(dir.join(".prepare.json"), receipt.to_string()).unwrap();
    }

    fn write_invented_swbf2(content_root: &Path, tools: &swbf2_tree::Swbf2Tools, generation: u32, enhanced: bool) {
        let dir = family_dir(content_root, GameFamily::Swbf2);
        fs::create_dir_all(dir.join("maps/zz2")).unwrap();
        fs::create_dir_all(dir.join("common/shell")).unwrap();
        fs::create_dir_all(dir.join("common/hud")).unwrap();
        fs::create_dir_all(dir.join("firstperson")).unwrap();
        fs::create_dir_all(dir.join("audio")).unwrap();
        fs::write(
            dir.join(bfe_content::layout::SWBF2_MARKER_FILE),
            bfe_content::layout::SWBF2_MARKER_BODY,
        )
        .unwrap();

        let put = |rel: &str, body: &[u8]| -> Value {
            let full = dir.join(rel);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(&full, body).unwrap();
            json!([rel, body.len()])
        };
        let put_hashed = |rel: &str, body: &[u8]| -> Value {
            use sha2::{Digest, Sha256};
            let full = dir.join(rel);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(&full, body).unwrap();
            let hash: String = Sha256::digest(body)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            json!([rel, body.len(), hash])
        };

        let fp_manifest = br#"{"version":2,"animsData":"anims.bin","rigs":{},"textures":{}}"#;
        let mut plan = vec!["map:zz2", "common"];
        let mut done = vec!["map:zz2", "common"];
        let mut outputs = serde_json::Map::new();
        outputs.insert(
            "map:zz2".into(),
            json!([
                put("maps/zz2/map.json", br#"{"family":"swbf2","missions":{}}"#),
                put("maps/zz2/geom.bin", b"invented-2005-mesh"),
            ]),
        );
        outputs.insert(
            "common".into(),
            json!([
                put("common/common.json", br#"{"family":"swbf2"}"#),
                put("common/shell/load2.json", br#"{"version":1}"#),
                put("common/hud/presentation.json", br#"{"version":1}"#),
                put_hashed("firstperson/anims.bin", b"invented-fp-keys"),
                put_hashed("firstperson/manifest.json", fp_manifest),
            ]),
        );
        outputs.insert("*".into(), json!([put("audio/index.json", b"{}")]));
        if enhanced {
            plan.push("audio:zz2cw");
            done.push("audio:zz2cw");
            outputs.insert("audio:zz2cw".into(), json!([]));
            fs::create_dir_all(dir.join("audio/enhanced/zz2cw")).unwrap();
            fs::write(
                dir.join("audio/enhanced/zz2cw/manifest.json"),
                br#"{"streams":1}"#,
            )
            .unwrap();
        }

        let receipt = json!({
            "family": "swbf2",
            "version": tools.content.state,
            "mapImportVersion": tools.content.maps,
            "muzzleVersion": tools.content.sides,
            "commonVersion": tools.content.common,
            "swbf2Version": generation,
            "game": "/opt/example/game2005/GameData/data/_lvl_pc",
            "plan": plan,
            "done": done,
            "outputs": Value::Object(outputs),
            "addOns": [],
            "failed": [],
            "skipped": [],
            "complete": true,
            "extras": {
                "enhancedSound": enhanced,
                "soundSteps": if enhanced { 0 } else { 1 }
            }
        });
        fs::write(dir.join(SWBF2_PREPARE_STATE_FILE), receipt.to_string()).unwrap();
    }

    #[test]
    fn swbf1_states_classify_every_receipt_and_file_condition() {
        let ver = checkout_content_version().unwrap();
        let root = temp_root("swbf1-states");

        // 1. Empty folder
        assert_eq!(inspect_swbf1_content(&root, &ver), Swbf1ContentState::Empty);

        // 2. Complete with Enhanced Sound on
        write_invented_swbf1(&root, &ver, true);
        let state = inspect_swbf1_content(&root, &ver);
        assert!(state.plays());
        assert!(!state.enhanced_sound_off());
        assert!(!state.needs_attention());

        // 3. Receipt says complete, but a map file is missing on disk
        fs::remove_file(root.join("maps/zz1/geom.bin")).unwrap();
        match inspect_swbf1_content(&root, &ver) {
            Swbf1ContentState::MissingFiles { missing_steps, .. } => {
                assert_eq!(missing_steps, vec!["map:zz1".to_string()]);
            }
            other => panic!("expected MissingFiles, got {other:?}"),
        }
        fs::write(root.join("maps/zz1/geom.bin"), b"restored").unwrap();

        // 4. Receipt says complete with Enhanced Sound on, but sound manifest missing
        fs::remove_file(root.join("audio/enhanced/zz1a/manifest.json")).unwrap();
        match inspect_swbf1_content(&root, &ver) {
            Swbf1ContentState::MissingFiles { missing_steps, .. } => {
                assert_eq!(missing_steps, vec!["audio:zz1a".to_string()]);
            }
            other => panic!("expected MissingFiles for audio, got {other:?}"),
        }

        // 5. Complete with Enhanced Sound off (e.g. memory fallback or user choice)
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        write_invented_swbf1(&root, &ver, false);
        let state = inspect_swbf1_content(&root, &ver);
        assert!(state.plays());
        assert!(state.enhanced_sound_off());

        // 6. Outdated generation in receipt
        let mut stale_ver = ver.clone();
        stale_ver.maps = ver.maps.saturating_sub(1);
        write_invented_swbf1(&root, &stale_ver, true);
        assert!(matches!(
            inspect_swbf1_content(&root, &ver),
            Swbf1ContentState::Outdated { .. }
        ));

        // 7. Incomplete receipt (complete: false)
        let mut raw: Value =
            serde_json::from_str(&fs::read_to_string(root.join(".prepare.json")).unwrap()).unwrap();
        raw["mapImportVersion"] = json!(ver.maps);
        raw["complete"] = json!(false);
        fs::write(root.join(".prepare.json"), raw.to_string()).unwrap();
        assert!(matches!(
            inspect_swbf1_content(&root, &ver),
            Swbf1ContentState::Outdated { .. }
        ));

        // 8. Missing receipt while prepared files exist
        fs::remove_file(root.join(".prepare.json")).unwrap();
        assert!(matches!(
            inspect_swbf1_content(&root, &ver),
            Swbf1ContentState::Outdated { .. }
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn swbf2_states_classify_complete_upgradable_resumable_stale_foreign_and_sound() {
        let tools = swbf2_tree::swbf2_tools(None).unwrap();
        let root = temp_root("swbf2-states");

        // 1. Empty
        assert_eq!(inspect_swbf2_content(&root, None).record, Swbf2Record::Empty);

        // 2. Complete with Enhanced Sound on
        write_invented_swbf2(&root, &tools, tools.generation, true);
        let health = inspect_swbf2_content(&root, None);
        assert_eq!(health.record, Swbf2Record::Complete);
        assert!(health.plays());
        assert!(!health.enhanced_sound_off());
        assert!(!health.needs_attention());
        assert!(health.verified_files >= 7);

        // 3. Complete receipt, missing Enhanced Sound manifest on disk
        fs::remove_file(family_dir(&root, GameFamily::Swbf2).join("audio/enhanced/zz2cw/manifest.json"))
            .unwrap();
        let health = inspect_swbf2_content(&root, None);
        assert_eq!(health.record, Swbf2Record::Complete);
        assert_eq!(health.missing_enhanced_sound, vec!["zz2cw".to_string()]);
        assert!(health.needs_attention());

        // 4. Complete with Enhanced Sound off
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        write_invented_swbf2(&root, &tools, tools.generation, false);
        let health = inspect_swbf2_content(&root, None);
        assert_eq!(health.record, Swbf2Record::Complete);
        assert!(health.enhanced_sound_off());

        // 5. Upgradable (older playable generation)
        if tools.generation > swbf2_tree::OLDEST_PLAYABLE_GENERATION {
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            write_invented_swbf2(&root, &tools, swbf2_tree::OLDEST_PLAYABLE_GENERATION, true);
            let health = inspect_swbf2_content(&root, None);
            assert_eq!(health.record, Swbf2Record::Upgradable);
            assert!(health.plays());
            assert!(health.needs_attention());
        }

        // 6. Resumable (listed output missing)
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        write_invented_swbf2(&root, &tools, tools.generation, true);
        fs::remove_file(family_dir(&root, GameFamily::Swbf2).join("maps/zz2/geom.bin")).unwrap();
        let health = inspect_swbf2_content(&root, None);
        assert_eq!(health.record, Swbf2Record::Resumable);
        assert!(!health.plays());
        assert!(health.needs_attention());

        // 7. Foreign (receipt deleted while files remain)
        fs::remove_file(family_dir(&root, GameFamily::Swbf2).join(SWBF2_PREPARE_STATE_FILE))
            .unwrap();
        let health = inspect_swbf2_content(&root, None);
        assert!(matches!(health.record, Swbf2Record::Foreign(_)));
        assert!(health.needs_attention());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn peak_bytes_needed_accounts_for_sequential_beside_and_swap() {
        let gb = 1024.0 * 1024.0 * 1024.0;
        // Rebuilding 2005 alone beside an existing 5.2 GB library needs 5.5 GB free.
        let one = peak_bytes_needed(&[SpaceRequest {
            family: GameFamily::Swbf2,
            needed_bytes: 5.5 * gb,
            mode: RebuildMode::BesideAndSwap {
                existing_bytes: 5.2 * gb,
            },
        }]);
        assert!((one - 5.5 * gb).abs() < 1.0);

        // Rebuilding both games sequentially swaps & frees 2004 (3.6 GB) before 2005 (5.5 GB):
        // net after 2004 is 0.3 GB, so peak during 2005 is 5.8 GB (not 9.4 GB!).
        let both_existing = peak_bytes_needed(&[
            SpaceRequest {
                family: GameFamily::Swbf1,
                needed_bytes: 3.9 * gb,
                mode: RebuildMode::BesideAndSwap {
                    existing_bytes: 3.6 * gb,
                },
            },
            SpaceRequest {
                family: GameFamily::Swbf2,
                needed_bytes: 5.5 * gb,
                mode: RebuildMode::BesideAndSwap {
                    existing_bytes: 5.2 * gb,
                },
            },
        ]);
        assert!((both_existing - 5.8 * gb).abs() < 1024.0, "{both_existing}");

        // Fresh install of both games (existing_bytes == 0) needs the full sum (9.4 GB).
        let both_fresh = peak_bytes_needed(&[
            SpaceRequest {
                family: GameFamily::Swbf1,
                needed_bytes: 3.9 * gb,
                mode: RebuildMode::BesideAndSwap {
                    existing_bytes: 0.0,
                },
            },
            SpaceRequest {
                family: GameFamily::Swbf2,
                needed_bytes: 5.5 * gb,
                mode: RebuildMode::BesideAndSwap {
                    existing_bytes: 0.0,
                },
            },
        ]);
        assert!((both_fresh - 9.4 * gb).abs() < 1024.0, "{both_fresh}");
    }

    #[test]
    fn commit_staged_swaps_each_family_independently_and_keeps_old_on_invalid_stage() {
        let ver = checkout_content_version().unwrap();
        let tools = swbf2_tree::swbf2_tools(None).unwrap();
        let outer = temp_root("swap");
        let live = outer.join("game-data");
        fs::create_dir_all(&live).unwrap();

        // Populate both live games with version "old".
        write_invented_swbf1(&live, &ver, true);
        write_invented_swbf2(&live, &tools, tools.generation, true);
        fs::write(live.join("maps/zz1/geom.bin"), b"old-2004").unwrap();
        let live_bf2_geom = family_dir(&live, GameFamily::Swbf2).join("maps/zz2/geom.bin");
        assert_eq!(fs::read(&live_bf2_geom).unwrap(), b"invented-2005-mesh");

        // Incomplete 2004 stage is refused without touching live 2004 or 2005.
        let bad_stage = create_staging_dir(&live, GameFamily::Swbf1).unwrap();
        assert!(commit_staged_family(&bad_stage, &live, GameFamily::Swbf1, None).is_err());
        assert_eq!(fs::read(live.join("maps/zz1/geom.bin")).unwrap(), b"old-2004");
        assert_eq!(fs::read(&live_bf2_geom).unwrap(), b"invented-2005-mesh");
        let _ = fs::remove_dir_all(&bad_stage);

        // Complete 2004 stage swaps into live and leaves live 2005 untouched.
        let stage1 = create_staging_dir(&live, GameFamily::Swbf1).unwrap();
        write_invented_swbf1(&stage1, &ver, true);
        fs::write(stage1.join("maps/zz1/geom.bin"), b"new-2004").unwrap();
        commit_staged_family(&stage1, &live, GameFamily::Swbf1, None).unwrap();
        assert!(!stage1.exists(), "staging folder removed after swap");
        assert_eq!(fs::read(live.join("maps/zz1/geom.bin")).unwrap(), b"new-2004");
        assert_eq!(
            inspect_swbf2_content(&live, None).record,
            Swbf2Record::Complete
        );

        // Complete 2005 stage swaps even over a Foreign 2005 tree and leaves live 2004 untouched.
        fs::remove_file(family_dir(&live, GameFamily::Swbf2).join(SWBF2_PREPARE_STATE_FILE))
            .unwrap();
        assert!(matches!(
            inspect_swbf2_content(&live, None).record,
            Swbf2Record::Foreign(_)
        ));
        let stage2 = create_staging_dir(&live, GameFamily::Swbf2).unwrap();
        write_invented_swbf2(&stage2, &tools, tools.generation, true);
        commit_staged_family(&stage2, &live, GameFamily::Swbf2, None).unwrap();
        assert!(!stage2.exists(), "2005 staging folder removed after swap");
        assert_eq!(
            inspect_swbf2_content(&live, None).record,
            Swbf2Record::Complete
        );
        assert_eq!(fs::read(live.join("maps/zz1/geom.bin")).unwrap(), b"new-2004");

        // Leftover staging folders are cleaned up by cleanup_stale_staging.
        let leftover = create_staging_dir(&live, GameFamily::Swbf2).unwrap();
        assert!(leftover.is_dir());
        cleanup_stale_staging(&live);
        assert!(!leftover.exists());

        let _ = fs::remove_dir_all(&outer);
    }

    /// The tools' record of verified sound is named by the folder's path: it follows a rebuilt
    /// library into place, whole, and only when the library does.
    #[test]
    fn the_record_of_verified_sound_follows_a_library_that_is_swapped_in() {
        let ver = checkout_content_version().unwrap();
        let tools = swbf2_tree::swbf2_tools(None).unwrap();
        let outer = temp_root("health");
        let live = outer.join("game-data");
        let records = outer.join("records");
        fs::create_dir_all(&records).unwrap();
        write_invented_swbf1(&live, &ver, true);
        write_invented_swbf2(&live, &tools, tools.generation, true);
        let record = |root: &Path, family| records.join(format!("{}.json", sound_health::key(&family_dir(root, family)).unwrap()));
        let commit = |stage: &Path, family| commit_staged_with_record(stage, &live, family, None, Some(&records));
        for family in [GameFamily::Swbf1, GameFamily::Swbf2] {
            let other = if family == GameFamily::Swbf1 { GameFamily::Swbf2 } else { GameFamily::Swbf1 };
            let of_live = record(&live, family);
            let old = r#"{"version":2,"whose":"the old library's"}"#;
            fs::write(&of_live, old).unwrap();
            fs::write(record(&live, other), "the other game's").unwrap();

            // A rebuild that is refused leaves both records, until it is thrown away.
            let refused = create_staging_dir(&live, family).unwrap();
            fs::create_dir_all(family_dir(&refused, family)).unwrap();
            let of_refused = record(&refused, family);
            fs::write(&of_refused, "a refused rebuild's").unwrap();
            assert!(commit(&refused, family).is_err());
            assert_eq!(fs::read_to_string(&of_live).unwrap(), old);
            assert!(of_refused.is_file());
            assert!(discard_with_records(&refused, Some(&records)));
            assert!(!of_refused.exists() && of_live.is_file());

            let stage = create_staging_dir(&live, family).unwrap();
            match family {
                GameFamily::Swbf1 => write_invented_swbf1(&stage, &ver, true),
                GameFamily::Swbf2 => write_invented_swbf2(&stage, &tools, tools.generation, true),
            }
            let of_stage = record(&stage, family);
            // Verdicts and what is to be tried again later, as the tools wrote them.
            let body = r#"{"version":2,"streams":{"streams/s/1.opus":[1,2,"ok"]},"retryEnhanced":{"after":5,"free":6,"reason":"x"}}"#;
            fs::write(&of_stage, body).unwrap();
            commit(&stage, family).unwrap();
            let given = |path: &Path| {
                let mut record: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
                assert!(record.as_object_mut().unwrap().remove("adopted").is_some());
                record.to_string()
            };
            assert_eq!(given(&of_live), serde_json::from_str::<Value>(body).unwrap().to_string());
            assert!(!of_stage.exists());
            assert_eq!(fs::read_to_string(record(&live, other)).unwrap(), "the other game's");

            // The swap is done and the record cannot be moved: the library is in its place all the
            // same, and says which record is its own until the next one replaces it.
            let rebuilt = |record_text: &str| {
                let stage = create_staging_dir(&live, family).unwrap();
                match family {
                    GameFamily::Swbf1 => write_invented_swbf1(&stage, &ver, true),
                    GameFamily::Swbf2 => write_invented_swbf2(&stage, &tools, tools.generation, true),
                }
                let of_stage = record(&stage, family);
                fs::write(&of_stage, record_text).unwrap();
                (stage, of_stage)
            };
            let (stage, waiting) = rebuilt(body);
            fs::remove_file(&of_live).unwrap();
            fs::create_dir_all(of_live.join("held")).unwrap();
            commit(&stage, family).unwrap();
            assert!(!stage.exists() && waiting.is_file());
            let note = sound_health::offered(&family_dir(&live, family)).unwrap();
            assert_eq!(waiting.file_stem().unwrap().to_str(), Some(note.record.as_str()));
            fs::remove_dir_all(&of_live).unwrap();
            let (stage, _) = rebuilt(r#"{"version":2,"newest":true}"#);
            commit(&stage, family).unwrap();
            assert_eq!(given(&of_live), r#"{"newest":true,"version":2}"#);
            assert!(!waiting.exists(), "the record of a library that is gone");
            assert_eq!(sound_health::offered(&family_dir(&live, family)), None);
        }
        let _ = fs::remove_dir_all(&outer);
    }

    fn files_below(folder: &Path) -> Vec<PathBuf> {
        let mut paths: Vec<_> = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).collect();
        paths.sort();
        paths.into_iter().flat_map(|path| if path.is_dir() { files_below(&path) } else { vec![path] }).collect()
    }

    /// The library that is replaced has a note of another library's move, being a copy of it, or its
    /// sound behind a link. What is not its own is as it was after the swap, and another program that
    /// has the records keeps the swap from starting.
    #[test]
    fn a_swap_changes_nothing_of_another_library_s() {
        let ver = checkout_content_version().unwrap();
        let tools = swbf2_tree::swbf2_tools(None).unwrap();
        for (family, linked) in [(GameFamily::Swbf1, false), (GameFamily::Swbf1, true), (GameFamily::Swbf2, false), (GameFamily::Swbf2, true)] {
            let case = format!("{family:?}, linked {linked}");
            let outer = temp_root("other-s");
            let (live, records, outside) = (outer.join("game-data"), outer.join("records"), outer.join("other drive"));
            fs::create_dir_all(&records).unwrap();
            let stage = create_staging_dir(&live, family).unwrap();
            for root in [&live, &stage] {
                match family {
                    GameFamily::Swbf1 => write_invented_swbf1(root, &ver, true),
                    GameFamily::Swbf2 => write_invented_swbf2(root, &tools, tools.generation, true),
                }
            }
            let (audio, own) = (family_dir(&live, family).join("audio"), sound_health::key(&family_dir(&live, family)).unwrap());
            let (theirs, elsewhere) = ("a".repeat(64), "b".repeat(64));
            let target = if linked { &own } else { &elsewhere };
            let note = json!({"record": theirs, "target": target, "id": "c".repeat(64)}).to_string();
            let place = family_dir(&live, family).join(sound_health::SOUND_NOTE);
            fs::write(&place, &note).unwrap();
            if linked {
                fs::rename(&audio, &outside).unwrap();
                #[cfg(unix)]
                std::os::unix::fs::symlink(&outside, &audio).unwrap();
                #[cfg(windows)]
                assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"])
                    .arg(audio.components().collect::<PathBuf>()).arg(&outside).output().unwrap().status.success());
                assert!(place.is_file(), "{case}");
            }
            let of_other = [format!("{theirs}.json"), format!("{theirs}.1.fresh.json"), format!("{elsewhere}.json")];
            of_other.iter().for_each(|name| fs::write(records.join(name), name).unwrap());
            let of_stage = records.join(format!("{}.json", sound_health::key(&family_dir(&stage, family)).unwrap()));
            fs::write(&of_stage, r#"{"version":2}"#).unwrap();
            let commit = || commit_staged_with_record(&stage, &live, family, None, Some(&records));

            let whole = |root: &Path| files_below(root).into_iter().map(|path| (fs::read(&path).unwrap(), path)).collect::<Vec<_>>();
            let before = (whole(&live), whole(&stage));
            let refused = |why: &str| {
                let error = commit().unwrap_err();
                assert!(error.contains(why) && error.contains("Your existing library was kept"), "{case}: {error}");
                assert!((whole(&live), whole(&stage)) == before && of_stage.is_file(), "{case}: {why}");
            };
            let held = Records::hold(&records).unwrap();
            refused("Another program");
            drop(held);
            // The lock cannot even be opened: nothing is swapped without it.
            fs::remove_file(records.join(".lock")).unwrap();
            fs::create_dir(records.join(".lock")).unwrap();
            refused("Could not use the records");
            fs::remove_dir(records.join(".lock")).unwrap();

            commit().unwrap();
            assert!(!stage.exists() && !of_stage.exists() && records.join(format!("{own}.json")).is_file(), "{case}");
            assert_eq!(sound_health::offered(&family_dir(&live, family)), None, "{case}");
            assert!(!fs::symlink_metadata(&audio).unwrap().file_type().is_symlink(), "{case}: the rebuild's own folder");
            for name in &of_other {
                assert_eq!(&fs::read_to_string(records.join(name)).unwrap(), name, "{case}");
            }
            if linked {
                assert_eq!(fs::read_to_string(outside.join("enhanced/.sound-record.json")).unwrap(), note, "{case}");
                assert!(outside.join("enhanced").read_dir().unwrap().count() > 1, "{case}");
            }
            let _ = fs::remove_dir_all(&outer);
        }
    }

    /// The 2005 library's folder is a link: the rebuild takes the link's place, and its record is
    /// named after that, not after where the link led.
    #[test]
    fn the_record_follows_a_rebuild_that_takes_the_place_of_a_link() {
        let tools = swbf2_tree::swbf2_tools(None).unwrap();
        let outer = temp_root("linked-tree");
        let (live, records, outside) = (outer.join("game-data"), outer.join("records"), outer.join("other drive"));
        fs::create_dir_all(&records).unwrap();
        fs::create_dir_all(live.join("swbf2")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("kept"), "x").unwrap();
        let tree = family_dir(&live, GameFamily::Swbf2);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &tree).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"])
            .arg(tree.components().collect::<PathBuf>()).arg(&outside).output().unwrap().status.success());
        let stage = create_staging_dir(&live, GameFamily::Swbf2).unwrap();
        write_invented_swbf2(&stage, &tools, tools.generation, true);
        let of = |root: &Path| records.join(format!("{}.json", sound_health::key(root).unwrap()));
        fs::write(of(&family_dir(&stage, GameFamily::Swbf2)), r#"{"version":2,"whose":"new"}"#).unwrap();
        commit_staged_with_record(&stage, &live, GameFamily::Swbf2, None, Some(&records)).unwrap();
        assert!(fs::read_to_string(of(&tree)).unwrap().contains("new"));
        assert_eq!(sound_health::offered(&tree), None);
        assert_eq!(fs::read_to_string(outside.join("kept")).unwrap(), "x");
        let _ = fs::remove_dir_all(&outer);
    }

    /// A rebuild whose note cannot be written is not moved into place, with Enhanced sound or without.
    /// It is kept, and goes in once the note can be.
    #[test]
    fn a_rebuild_that_cannot_have_its_note_leaves_the_library_and_is_kept_for_another_try() {
        let ver = checkout_content_version().unwrap();
        let tools = swbf2_tree::swbf2_tools(None).unwrap();
        for (family, enhanced) in [(GameFamily::Swbf1, true), (GameFamily::Swbf1, false), (GameFamily::Swbf2, true), (GameFamily::Swbf2, false)] {
            let case = format!("{family:?}, enhanced {enhanced}");
            // A file that moves with the library and that no check of it asks about.
            let name = if family == GameFamily::Swbf1 { "maps/whose/name" } else { "water/whose" };
            let outer = temp_root("no-note");
            let (live, records) = (outer.join("game-data"), outer.join("records"));
            fs::create_dir_all(&records).unwrap();
            let stage = create_staging_dir(&live, family).unwrap();
            for (root, whose) in [(&live, "old"), (&stage, "new")] {
                match family {
                    GameFamily::Swbf1 => write_invented_swbf1(root, &ver, enhanced),
                    GameFamily::Swbf2 => write_invented_swbf2(root, &tools, tools.generation, enhanced),
                }
                fs::create_dir_all(family_dir(root, family).join(name).parent().unwrap()).unwrap();
                fs::write(family_dir(root, family).join(name), whose).unwrap();
            }
            mark_core_done(&stage, family, &outer.join("game"), &live).unwrap();
            let whose = |root: &Path| fs::read_to_string(family_dir(root, family).join(name)).unwrap();
            let (of_live, of_stage) = [&live, &stage].map(|root| records.join(format!("{}.json", sound_health::key(&family_dir(root, family)).unwrap()))).into();
            fs::write(&of_live, r#"{"version":2,"whose":"old"}"#).unwrap();
            fs::write(&of_stage, r#"{"version":2,"whose":"new"}"#).unwrap();
            // Something that cannot be replaced has the note's place.
            let taken = family_dir(&stage, family).join(if enhanced { sound_health::SOUND_NOTE } else { ".locks/.sound-record.json" });
            fs::create_dir_all(taken.join("held")).unwrap();
            let commit = || commit_staged_with_record(&stage, &live, family, None, Some(&records));
            let error = commit().unwrap_err();
            assert!(error.contains("Your existing library was kept"), "{case}: {error}");
            assert_eq!((whose(&live), whose(&stage)), ("old".into(), "new".into()), "{case}");
            assert_eq!(fs::read_to_string(&of_live).unwrap(), r#"{"version":2,"whose":"old"}"#, "{case}");
            assert!(!discard_staging(&stage) && of_stage.is_file(), "{case}");
            fs::remove_dir_all(&taken).unwrap();
            commit().unwrap();
            assert_eq!(whose(&live), "new", "{case}");
            assert!(fs::read_to_string(&of_live).unwrap().contains("new") && !stage.exists(), "{case}");
            let _ = fs::remove_dir_all(&outer);
        }
    }

    /// The 2004 swap moves one folder at a time. Wherever it stops, the sound that is in the
    /// library's place has its own note there: the old library's or the rebuilt one's.
    #[test]
    fn a_2004_library_s_sound_is_never_in_place_without_its_note() {
        for enhanced in [true, false] {
            let outer = temp_root("note-order");
            let (live, stage, aside) = (outer.join("live"), outer.join("stage"), outer.join("aside"));
            let ver = checkout_content_version().unwrap();
            fs::create_dir_all(&aside).unwrap();
            let mut notes = Vec::new();
            for (root, name) in [(&live, "old"), (&stage, "new")] {
                write_invented_swbf1(root, &ver, enhanced);
                fs::create_dir_all(root.join("audio")).unwrap();
                fs::write(root.join("audio/whose"), name).unwrap();
                notes.push((name.to_string(), sound_health::offer(root, &sound_health::key(&live).unwrap()).unwrap().unwrap()));
            }
            let check = |step: &str| {
                let Ok(whose) = fs::read_to_string(live.join("audio/whose")) else { return false };
                let own = notes.iter().find(|(name, _)| *name == whose).map(|(_, note)| note.clone());
                assert_eq!(sound_health::offered(&live), own, "enhanced {enhanced}, {whose} sound, after {step}");
                true
            };
            let mut seen = 0;
            for (from, to, order) in [(&live, &aside, swbf1_aside().collect::<Vec<_>>()), (&stage, &live, SWBF1_ENTRIES.iter().collect())] {
                for entry in order.into_iter().filter(|entry| from.join(entry).exists()) {
                    fs::rename(from.join(entry), to.join(entry)).unwrap();
                    seen += usize::from(check(entry));
                }
            }
            assert!(seen >= 3, "{seen}");
            assert!(check("the swap") && sound_health::offered(&live).as_ref() == Some(&notes[1].1));
            let _ = fs::remove_dir_all(&outer);
        }
    }

    /// Power lost in the middle of a swap: the old library moved aside into the staging folder,
    /// the new one not yet in its place. The staging folder's core is done, so nothing removes
    /// it, and the next start finishes the swap: each game's library is complete again.
    #[test]
    fn a_swap_stopped_half_way_is_finished_by_the_next_start() {
        let ver = checkout_content_version().unwrap();
        let tools = swbf2_tree::swbf2_tools(None).unwrap();
        let outer = temp_root("halfswap");
        let live = outer.join("game-data");
        fs::create_dir_all(&live).unwrap();
        write_invented_swbf1(&live, &ver, true);
        write_invented_swbf2(&live, &tools, tools.generation, true);
        let game = outer.join("game");

        // 2005: the old tree moved aside, then the power went.
        let stage = create_staging_dir(&live, GameFamily::Swbf2).unwrap();
        write_invented_swbf2(&stage, &tools, tools.generation, true);
        // The new tree's mesh, the size its record lists.
        fs::write(family_dir(&stage, GameFamily::Swbf2).join("maps/zz2/geom.bin"), b"invented-2005-NEW!").unwrap();
        mark_core_done(&stage, GameFamily::Swbf2, &game, &live).unwrap();
        fs::rename(family_dir(&live, GameFamily::Swbf2), stage.join(".old-swbf2")).unwrap();
        assert!(!matches!(inspect_swbf2_content(&live, None).record, Swbf2Record::Complete));
        // The next start: the cleanup keeps it, the finishing takes it and swaps it in.
        cleanup_stale_staging(&live);
        let found = take_finished_cores(&live);
        assert_eq!(found.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>(), vec![stage.clone()]);
        commit_staged_family(&stage, &live, GameFamily::Swbf2, None).unwrap();
        assert_eq!(inspect_swbf2_content(&live, None).record, Swbf2Record::Complete);
        assert_eq!(fs::read(family_dir(&live, GameFamily::Swbf2).join("maps/zz2/geom.bin")).unwrap(), b"invented-2005-NEW!");
        assert!(!stage.exists());

        // 2004: the swap moves each folder in turn; the power went after the maps were moved aside.
        let stage = create_staging_dir(&live, GameFamily::Swbf1).unwrap();
        write_invented_swbf1(&stage, &ver, true);
        fs::write(stage.join("maps/zz1/geom.bin"), b"new-2004").unwrap();
        mark_core_done(&stage, GameFamily::Swbf1, &game, &live).unwrap();
        fs::create_dir_all(stage.join(".old-backup")).unwrap();
        fs::rename(live.join("maps"), stage.join(".old-backup/maps")).unwrap();
        cleanup_stale_staging(&live);
        assert_eq!(take_finished_cores(&live).len(), 1);
        commit_staged_family(&stage, &live, GameFamily::Swbf1, None).unwrap();
        assert_eq!(fs::read(live.join("maps/zz1/geom.bin")).unwrap(), b"new-2004");
        assert!(live.join("common").is_dir() && live.join(".prepare.json").is_file());
        assert_eq!(inspect_swbf2_content(&live, None).record, Swbf2Record::Complete, "the 2005 tree untouched");
        assert!(!stage.exists());
        let _ = fs::remove_dir_all(&outer);
    }

    /// A probe, not a check of this tree: what YOUR GAME CONTENT and EXPORT see of the library at
    /// `BFE_PROBE_LIBRARY` (with the tools at `BFE_PROBE_TOOLS`), one line, failing when a game
    /// named in `BFE_PROBE_EXPECT` (`swbf1`, `swbf2`) does not play. Run with `--ignored`.
    #[test]
    #[ignore = "probes a real library named in BFE_PROBE_LIBRARY"]
    fn probe_library_as_your_game_content_sees_it() {
        let Some(root) = std::env::var_os("BFE_PROBE_LIBRARY").map(PathBuf::from) else {
            return;
        };
        let tools = std::env::var_os("BFE_PROBE_TOOLS").map(PathBuf::from);
        let health = inspect_library(&root, tools.as_deref());
        let tree_plays = crate::swbf2_tree::swbf2_tools(tools.as_deref())
            .ok()
            .and_then(|tools| crate::swbf2_tree::locate(&root).ok().map(|tree| (tools, tree)))
            .and_then(|(tools, tree)| crate::swbf2_tree::inspect(&tree.dir, &tools, None).ok())
            .map(|record| record.plays());
        println!(
            "probe: swbf1 plays {} ({:?}); swbf2 plays {} (export check {:?}), missing enhanced banks {}",
            health.swbf1.plays(),
            std::mem::discriminant(&health.swbf1),
            health.swbf2.plays(),
            tree_plays,
            health.swbf2.missing_enhanced_sound.len()
        );
        let expect = std::env::var("BFE_PROBE_EXPECT").unwrap_or_default();
        if expect.contains("swbf1") {
            assert!(health.swbf1.plays(), "2004 does not play");
        }
        if expect.contains("swbf2") {
            assert!(health.swbf2.plays() && tree_plays == Some(true), "2005 does not play");
        }
    }

    /// A re-preparation stopped by a close, a kill or a power cut leaves its staging folder as it
    /// was: whether its core was done decides whether the next start keeps and finishes it.
    #[test]
    fn a_staging_folder_whose_core_is_done_survives_close_kill_and_cleanup() {
        let outer = temp_root("coredone");
        let live = outer.join("game-data");
        fs::create_dir_all(&live).unwrap();
        let game = outer.join("game");

        // Closed, killed or switched off after the core was done: the marker is in the folder.
        let finished = create_staging_dir(&live, GameFamily::Swbf1).unwrap();
        fs::write(finished.join("prepared-map.json"), b"core").unwrap();
        mark_core_done(&finished, GameFamily::Swbf1, &game, &live).unwrap();
        // Stopped (or cancelled) before the core was done: nothing playable in it.
        let unfinished = create_staging_dir(&live, GameFamily::Swbf2).unwrap();

        cleanup_stale_staging(&live);
        assert!(finished.join("prepared-map.json").is_file(), "a finished core is never removed");
        assert!(!unfinished.exists(), "a staging folder with nothing playable goes");
        assert!(!discard_staging(&finished) && finished.is_dir(), "no discard path removes it either");

        // The next start finds it, with what it needs to finish it, and counts the try.
        let found = take_finished_cores(&live);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, finished);
        assert_eq!(found[0].1.family, "swbf1");
        assert_eq!(PathBuf::from(&found[0].1.game), game);
        assert_eq!(PathBuf::from(&found[0].1.target), live);
        assert_eq!(found[0].1.tries, 1);

        // One whose finishing keeps failing is given up after CORE_DONE_TRIES starts.
        for _ in 1..CORE_DONE_TRIES {
            assert_eq!(take_finished_cores(&live).len(), 1);
        }
        assert!(take_finished_cores(&live).is_empty());
        assert!(core_done(&finished).is_none());
        cleanup_stale_staging(&live);
        assert!(!finished.exists());

        let _ = fs::remove_dir_all(&outer);
    }

    /// A library at the top of a drive is told plainly, before anything is made, that a rebuild
    /// needs a folder beside it and which folder to choose instead.
    #[test]
    fn a_rebuild_of_a_library_at_the_top_of_a_drive_says_what_to_choose_instead() {
        let top = Path::new(std::path::MAIN_SEPARATOR_STR);
        let error = create_staging_dir(top, GameFamily::Swbf2).unwrap_err();
        assert!(error.contains("top of a drive") && error.contains("Nothing was changed"), "{error}");
        assert!(error.contains(&top.join("Battlefront Eternal").display().to_string()), "{error}");
    }

    /// A content folder reached through a link (on Windows a junction, often to another drive)
    /// stages beside the folder it really is, so the finished library swaps in by renaming on one
    /// drive; the cleanup and the finishing of a staged core look there too.
    #[cfg(unix)]
    #[test]
    fn a_linked_content_folder_stages_beside_the_folder_it_really_is() {
        let outer = temp_root("linked");
        let real = outer.join("other drive").join("bfe-data");
        fs::create_dir_all(&real).unwrap();
        fs::create_dir_all(outer.join("profile")).unwrap();
        let live = outer.join("profile").join("game-data");
        std::os::unix::fs::symlink(&real, &live).unwrap();
        let stage = create_staging_dir(&live, GameFamily::Swbf2).unwrap();
        assert_eq!(stage.parent(), Some(fs::canonicalize(outer.join("other drive")).unwrap().as_path()));
        mark_core_done(&stage, GameFamily::Swbf2, &outer.join("game"), &live).unwrap();
        assert_eq!(take_finished_cores(&live).len(), 1);
        fs::remove_file(stage.join(CORE_DONE_FILE)).unwrap();
        cleanup_stale_staging(&live);
        assert!(!stage.exists(), "a stopped run's folder there is found and removed");
        let _ = fs::remove_dir_all(&outer);
    }

    /// A second start of the game (a double click while one is preparing) leaves alone the
    /// staging folder a running preparation holds the lock of, on every platform; it was removed
    /// under the running preparation on Windows, which never saw the lock held.
    #[test]
    fn a_second_start_leaves_a_running_preparations_staging_folder_alone() {
        let outer = temp_root("inuse");
        let live = outer.join("game-data");
        fs::create_dir_all(&live).unwrap();
        for (family, lock) in [(GameFamily::Swbf1, ".prepare.lock"), (GameFamily::Swbf2, "swbf2/.content/.prepare.lock")] {
            let running = create_staging_dir(&live, family).unwrap();
            fs::create_dir_all(running.join(lock).parent().unwrap()).unwrap();
            let held = fs::File::create(running.join(lock)).unwrap();
            held.try_lock().unwrap();
            fs::write(running.join("prepared-map.json"), b"half way").unwrap();
            assert!(staging_in_use(&running), "{family:?}");
            cleanup_stale_staging(&live);
            assert!(running.join("prepared-map.json").is_file(), "{family:?}: a running preparation's folder stays");
            assert!(take_finished_cores(&live).is_empty());
            drop(held);
            // A process another test starts holds copies of this process's open files between its
            // fork and its exec, so a lock just let go can look held for a moment: the next start's
            // cleanup is run again until it has run once with the lock free.
            for _ in 0..400 {
                cleanup_stale_staging(&live);
                if !running.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            assert!(!running.exists(), "{family:?}: once it has ended, its folder is a leftover");
        }
        let _ = fs::remove_dir_all(&outer);
    }

    /// CANCEL before the core is done discards the staging folder (the library is untouched and
    /// nothing playable is lost); a commit swaps a finished one in and removes it with its marker.
    #[test]
    fn cancel_before_the_core_discards_and_a_commit_takes_the_marker_with_the_folder() {
        let outer = temp_root("corecancel");
        let live = outer.join("game-data");
        fs::create_dir_all(&live).unwrap();
        let stage = create_staging_dir(&live, GameFamily::Swbf1).unwrap();
        assert!(discard_staging(&stage) && !stage.exists());

        let ver = checkout_content_version().unwrap();
        let stage = create_staging_dir(&live, GameFamily::Swbf1).unwrap();
        write_invented_swbf1(&stage, &ver, true);
        mark_core_done(&stage, GameFamily::Swbf1, &outer.join("game"), &live).unwrap();
        commit_staged_family(&stage, &live, GameFamily::Swbf1, None).unwrap();
        assert!(!stage.exists());
        assert!(!live.join(CORE_DONE_FILE).exists(), "the marker never enters the library");
        let _ = fs::remove_dir_all(&outer);
    }

    #[test]
    fn in_library_normalizer_unifies_all_three_gen14_variants_and_preserves_hardlinks() {
        let outer = temp_root("norm3");
        let make_variant = |name: &str, channel: i32, accel_key: &str| {
            let root = outer.join(name);
            let bf2 = family_dir(&root, GameFamily::Swbf2);
            fs::create_dir_all(bf2.join("sides/qq")).unwrap();
            fs::create_dir_all(bf2.join("maps/zz2/vehicles")).unwrap();
            let units = serde_json::json!({
                "family": "swbf2",
                "side": "qq",
                "units": {
                    "qq_hero_alpha": {
                        "class": "qq_hero_alpha",
                        "base": "soldier",
                        "properties": [
                            [accel_key, "70.0"],
                            ["WeaponSection", "1"],
                            ["WeaponName", "qq_weap_rifle"],
                            ["WeaponSection", "2"],
                            ["WeaponName", "qq_weap_launcher"],
                            ["WeaponSection", "3"],
                            ["WeaponName", "qq_weap_bomb"],
                            ["WeaponChannel", "1"]
                        ],
                        "weapons": [
                            {"slot": 1, "weaponSection": "1", "weapon": "qq_weap_rifle", "channel": 0},
                            {"slot": 2, "weaponSection": "2", "weapon": "qq_weap_launcher", "channel": channel, "ordnance": {accel_key: "80.0", "properties": [[accel_key, "80.0"]]}},
                            {"slot": 3, "weaponSection": "3", "weapon": "qq_weap_bomb", "channel": 1}
                        ]
                    }
                }
            });
            let classes = serde_json::json!({
                "entc": {
                    "qq_prop": {
                        "properties": [
                            [accel_key, "10.0"],
                            ["attachedmesh", "qq_mesh"],
                            ["priority", "1.0"],
                            ["transparent", "1"]
                        ]
                    }
                }
            });
            let vehicles = serde_json::json!({
                "family": "swbf2",
                "classes": {
                    "qq_droid": {
                        "properties": [[accel_key, "5.0"]]
                    }
                }
            });
            let v_bytes = serialize_swbf2_json(&vehicles, true).unwrap();
            let map = serde_json::json!({
                "family": "swbf2",
                "vehicles": "vehicles/vehicles.json",
                "vehiclePackSha256": sha256_hex(&v_bytes)
            });
            fs::write(bf2.join("sides/qq/units.json"), serialize_swbf2_json(&units, false).unwrap()).unwrap();
            fs::write(bf2.join("sides/qq/classes.json"), serialize_swbf2_json(&classes, false).unwrap()).unwrap();
            fs::write(bf2.join("maps/zz2/classes.json"), serialize_swbf2_json(&classes, false).unwrap()).unwrap();
            fs::write(bf2.join("maps/zz2/vehicles/vehicles.json"), &v_bytes).unwrap();
            fs::write(bf2.join("maps/zz2/map.json"), serialize_swbf2_json(&map, false).unwrap()).unwrap();
            root
        };

        let nov27 = make_variant("nov27", 1, "acceleration");
        let p393 = make_variant("p393", 0, "acceleration");
        let p395 = make_variant("p395", 0, "Acceleration");
        // Fix p395 classes.json to already have canonical spelling for all 4 keys.
        for rel in ["sides/qq/classes.json", "maps/zz2/classes.json"] {
            let p = family_dir(&p395, GameFamily::Swbf2).join(rel);
            let txt = fs::read_to_string(&p)
                .unwrap()
                .replace("\"attachedmesh\"", "\"AttachedMesh\"")
                .replace("\"priority\"", "\"Priority\"")
                .replace("\"transparent\"", "\"Transparent\"");
            fs::write(&p, txt).unwrap();
        }

        // Create a hardlink beside nov27's units.json to prove atomic rename never mutates shared links.
        let hardlink_probe = outer.join("hardlink-copy.json");
        let nov27_units = family_dir(&nov27, GameFamily::Swbf2).join("sides/qq/units.json");
        let before_bytes = fs::read(&nov27_units).unwrap();
        fs::hard_link(&nov27_units, &hardlink_probe).unwrap();

        assert!(swbf2_needs_canonical_normalize(&family_dir(&nov27, GameFamily::Swbf2)));
        assert!(swbf2_needs_canonical_normalize(&family_dir(&p393, GameFamily::Swbf2)));
        assert!(!swbf2_needs_canonical_normalize(&family_dir(&p395, GameFamily::Swbf2)));

        // Already-canonical p395 rewrites 0 files.
        assert_eq!(normalize_swbf2_library_in_place(&p395).unwrap(), 0);
        // Both legacy variants rewrite cleanly.
        assert!(normalize_swbf2_library_in_place(&nov27).unwrap() >= 4);
        assert!(normalize_swbf2_library_in_place(&p393).unwrap() >= 4);
        // Second pass is a no-op (idempotent).
        assert_eq!(normalize_swbf2_library_in_place(&nov27).unwrap(), 0);
        assert_eq!(normalize_swbf2_library_in_place(&p393).unwrap(), 0);

        // Hardlink probe kept original bytes untouched!
        assert_eq!(fs::read(&hardlink_probe).unwrap(), before_bytes);

        // All three variants now match canonically file-for-file!
        for rel in [
            "sides/qq/units.json",
            "sides/qq/classes.json",
            "maps/zz2/classes.json",
            "maps/zz2/vehicles/vehicles.json",
            "maps/zz2/map.json",
        ] {
            let a: Value = serde_json::from_slice(&fs::read(family_dir(&nov27, GameFamily::Swbf2).join(rel)).unwrap()).unwrap();
            let b: Value = serde_json::from_slice(&fs::read(family_dir(&p393, GameFamily::Swbf2).join(rel)).unwrap()).unwrap();
            let c: Value = serde_json::from_slice(&fs::read(family_dir(&p395, GameFamily::Swbf2).join(rel)).unwrap()).unwrap();
            assert_eq!(a, c, "nov27 != p395 for {rel}");
            assert_eq!(b, c, "p393 != p395 for {rel}");
        }

        let _ = fs::remove_dir_all(&outer);
    }

    #[test]
    fn normalize_swbf2_preserves_python_key_order_and_exact_vehicle_pack_sha256() {
        let root = temp_root("norm-python-bytes");
        let bf2 = family_dir(&root, GameFamily::Swbf2);
        fs::create_dir_all(bf2.join("sides/qq")).unwrap();
        fs::create_dir_all(bf2.join("maps/zz2/vehicles")).unwrap();
        fs::write(
            bf2.join(bfe_content::layout::SWBF2_MARKER_FILE),
            bfe_content::layout::SWBF2_MARKER_BODY,
        )
        .unwrap();

        // Non-alphabetical Python insertion order: "family" before "version" before "classes".
        let legacy_vehicles = concat!(
            r#"{"family":"swbf2","version":1,"classes":{"qq_veh":{"properties":"#,
            r#"[["acceleration","5.0"],["attachedmesh","qq_m"],["priority","1.0"],["transparent","1"]]}}}"#,
        );
        let expected_vehicles = concat!(
            r#"{"family":"swbf2","version":1,"classes":{"qq_veh":{"properties":"#,
            r#"[["Acceleration","5.0"],["AttachedMesh","qq_m"],["Priority","1.0"],["Transparent","1"]]}}}"#,
        );
        let legacy_map = format!(
            r#"{{"family": "swbf2", "vehicles": "vehicles/vehicles.json", "vehiclePackSha256": "{}"}}"#,
            sha256_hex(legacy_vehicles.as_bytes()),
        );
        let expected_map = format!(
            r#"{{"family": "swbf2", "vehicles": "vehicles/vehicles.json", "vehiclePackSha256": "{}"}}"#,
            sha256_hex(expected_vehicles.as_bytes()),
        );
        let legacy_units = concat!(
            r#"{"family": "swbf2", "side": "qq", "units": {"qq_trooper": {"base": "soldier", "#,
            r#""properties": [["WeaponSection", "1"], ["WeaponName", "qq_rifle"], ["WeaponSection", "2"], ["WeaponName", "qq_pistol"], ["acceleration", "7.0"]], "#,
            r#""weapons": [{"slot": 1, "weaponSection": "1", "weapon": "qq_rifle", "channel": 0, "acceleration": "7.0", "properties": [["acceleration", "7.0"]]}, "#,
            r#"{"slot": 2, "weaponSection": "2", "weapon": "qq_pistol", "channel": 1, "properties": [["priority", "2.0"]]}], "#,
            r#""mesh": {"transparent": true}}}}"#,
        );
        let expected_units = concat!(
            r#"{"family": "swbf2", "side": "qq", "units": {"qq_trooper": {"base": "soldier", "#,
            r#""properties": [["WeaponSection", "1"], ["WeaponName", "qq_rifle"], ["WeaponSection", "2"], ["WeaponName", "qq_pistol"], ["Acceleration", "7.0"]], "#,
            r#""weapons": [{"slot": 1, "weaponSection": "1", "weapon": "qq_rifle", "channel": 0, "Acceleration": "7.0", "properties": [["Acceleration", "7.0"]]}, "#,
            r#"{"slot": 2, "weaponSection": "2", "weapon": "qq_pistol", "channel": 0, "properties": [["Priority", "2.0"]]}], "#,
            r#""mesh": {"transparent": true}}}}"#,
        );

        fs::write(bf2.join("maps/zz2/vehicles/vehicles.json"), legacy_vehicles).unwrap();
        fs::write(bf2.join("maps/zz2/map.json"), &legacy_map).unwrap();
        fs::write(bf2.join("sides/qq/units.json"), legacy_units).unwrap();

        assert_eq!(normalize_swbf2_library_in_place(&root).unwrap(), 3);
        assert_eq!(
            fs::read_to_string(bf2.join("maps/zz2/vehicles/vehicles.json")).unwrap(),
            expected_vehicles,
        );
        assert_eq!(
            fs::read_to_string(bf2.join("maps/zz2/map.json")).unwrap(),
            expected_map,
        );
        assert_eq!(
            fs::read_to_string(bf2.join("sides/qq/units.json")).unwrap(),
            expected_units,
        );
        assert_eq!(normalize_swbf2_library_in_place(&root).unwrap(), 0);

        let _ = fs::remove_dir_all(&root);
    }
}
