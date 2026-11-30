//! Ordered overlay composition for replacement mods (docs/mods-internals.md).
//!
//! Each prepared replacement mod stores its own prepared files beside the
//! library under `mods/<id>/prepared/<generation>/`. When one or more
//! replacement mods are enabled for a game (and "Classic only" is off),
//! [`compose_root`] builds a cached content root under `mods/.overlay/` by
//! hard-linking the base root's files for the battle's map, applying each
//! enabled replacement mod in load order (later wins), merging shared index
//! manifests (`audio/index.json`, `common/hud/presentation.json`,
//! `common/shell/load2.json`, `common/common.json`, `common/shell/shell.json`,
//! `firstperson/manifest.json`, `missions.json`), and never modifying any file
//! in the base library.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bfe_family::GameFamily;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::files::read_file;
use crate::layout::family_dir;
use crate::mods::ModRecord;

/// Hidden folder inside `mods/` holding materialized overlay roots.
pub const OVERLAY_CACHE_DIR: &str = ".overlay";

const READY_MARKER: &str = ".overlay-ready";
const MOD_RECEIPT: &str = ".prepare-mod.json";
const LOCK_FILE: &str = ".prepare.lock";
const MAX_MANIFEST_BYTES: u32 = 64 * 1024 * 1024;
const MAX_CACHED_OVERLAYS: usize = 8;

/// Directories copied/linked from the 2004 library root (which may sit beside
/// the 2005 tree or unrelated files).
const SWBF1_LIBRARY_DIRS: &[&str] = &["audio", "common", "sides"];

/// Relative path prefixes permitted when overlaying a player's own cosmetic-only
/// replacement mods in an online session: never anything the simulation reads.
const COSMETIC_PREFIXES: &[&str] = &["audio/", "common/shell/", "common/hud/"];

static WORK_SEQ: AtomicU32 = AtomicU32::new(1);

/// One replacement layer to apply on top of a base content root.
pub(crate) struct OverlayLayer<'a> {
    pub record: &'a ModRecord,
    pub prepared_dir: PathBuf,
    /// When true, only cosmetic asset paths (`audio/`, `common/shell/`,
    /// `common/hud/`) are applied so simulation admission digests cannot change.
    pub cosmetic_only: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OverlayReceipt {
    #[serde(default)]
    overlay_files: Vec<String>,
    #[serde(default)]
    replaced_banks: Vec<String>,
}

/// Removes the cached `.overlay/` directory under `mods_dir`, if present.
pub fn prune_overlay_cache(mods_dir: &Path) {
    let dir = mods_dir.join(OVERLAY_CACHE_DIR);
    if dir.exists() {
        let _ = fs::remove_dir_all(dir);
    }
}

/// Composes (or reuses from cache) a content root under `mods_dir/.overlay/`
/// that layers `layers` (in load order, later wins) over `base_root` for
/// `family` and `map` (empty `map` for shell-only loading).
///
/// Falls back to `base_root` on any I/O error rather than breaking a battle.
pub(crate) fn compose_root(
    mods_dir: &Path,
    base_root: &Path,
    family: GameFamily,
    map: &str,
    layers: &[OverlayLayer<'_>],
) -> PathBuf {
    if layers.is_empty() {
        return base_root.to_path_buf();
    }
    compose_root_checked(mods_dir, base_root, family, map, layers)
        .unwrap_or_else(|_| base_root.to_path_buf())
}

fn compose_root_checked(
    mods_dir: &Path,
    base_root: &Path,
    family: GameFamily,
    map: &str,
    layers: &[OverlayLayer<'_>],
) -> Result<PathBuf, String> {
    let candidate = family_dir(base_root, family);
    let base_family = if candidate.is_dir() {
        candidate
    } else if family == GameFamily::Swbf2 && crate::layout::is_swbf2_marked_dir(base_root) {
        base_root.to_path_buf()
    } else {
        return Ok(base_root.to_path_buf());
    };
    let clean_map = safe_map_slug(map);
    let key = cache_key(&base_family, family, clean_map, layers);
    let slug = format!("{}-{}-{:08x}{:08x}", family.as_str(), if clean_map.is_empty() { "shell" } else { clean_map }, fnv1a_32(key.as_bytes(), 0x811c_9dc5), fnv1a_32(key.as_bytes(), 0x050c_5d1f));
    let cache_dir = mods_dir.join(OVERLAY_CACHE_DIR);
    let target = cache_dir.join(&slug);
    let marker = target.join(READY_MARKER);
    if let Ok(existing) = read_file(&marker, 65_536) {
        if existing == key.as_bytes() {
            return Ok(target);
        }
    }

    fs::create_dir_all(&cache_dir).map_err(|e| format!("Failed creating {}: {e}", cache_dir.display()))?;
    let seq = WORK_SEQ.fetch_add(1, Ordering::Relaxed);
    let work = cache_dir.join(format!(".work-{slug}-{}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    let build = build_overlay(&work, &base_family, family, clean_map, layers, &key);
    if let Err(err) = build {
        let _ = fs::remove_dir_all(&work);
        return Err(err);
    }

    // Publish atomically; if another thread just finished the exact same key,
    // keep theirs and discard our work copy.
    if let Ok(existing) = read_file(&marker, 65_536) {
        if existing == key.as_bytes() {
            let _ = fs::remove_dir_all(&work);
            return Ok(target);
        }
    }
    let stale = if target.exists() {
        let aside = cache_dir.join(format!(".stale-{slug}-{}-{seq}", std::process::id()));
        if fs::rename(&target, &aside).is_ok() {
            Some(aside)
        } else {
            let _ = fs::remove_dir_all(&target);
            None
        }
    } else {
        None
    };
    if let Err(err) = fs::rename(&work, &target) {
        let _ = fs::remove_dir_all(&work);
        if let Some(aside) = stale {
            let _ = fs::rename(aside, &target);
        }
        if let Ok(existing) = read_file(&marker, 65_536) {
            if existing == key.as_bytes() {
                return Ok(target);
            }
        }
        return Err(format!("Failed publishing overlay {}: {err}", target.display()));
    }
    if let Some(aside) = stale {
        let _ = fs::remove_dir_all(aside);
    }
    trim_cache(&cache_dir, &slug);
    Ok(target)
}

fn build_overlay(
    work: &Path,
    base_family: &Path,
    family: GameFamily,
    map: &str,
    layers: &[OverlayLayer<'_>],
    key: &str,
) -> Result<(), String> {
    let work_family = family_dir(work, family);
    fs::create_dir_all(&work_family).map_err(|e| format!("Failed creating {}: {e}", work_family.display()))?;

    // Collect every overlay's file list and replaced sound banks up front so
    // base linking skips replaced Enhanced audio banks straight away.
    let mut plans: Vec<(PathBuf, Vec<String>, bool)> = Vec::with_capacity(layers.len());
    let mut replaced_banks: BTreeSet<String> = BTreeSet::new();
    for layer in layers {
        let overlay_family = family_dir(&layer.prepared_dir, family);
        if !overlay_family.is_dir() {
            continue;
        }
        let (files, banks) = collect_layer_files(&overlay_family, layer.cosmetic_only)?;
        replaced_banks.extend(banks);
        if !files.is_empty() {
            plans.push((overlay_family, files, layer.cosmetic_only));
        }
    }

    let map_banks = if map.is_empty() { BTreeSet::new() } else { banks_for_map(base_family, map) };
    link_base(base_family, &work_family, family, map, &map_banks, &replaced_banks)?;

    // Track PNG textures overwritten without a matching fresh ktx2.json in the
    // same folder so stale compressed twins from the base library never shadow
    // a mod's replacement PNGs, and track replaced stream stems so Enhanced
    // audio manifests drop upscaled entries for streams a mod replaced.
    let mut overridden_pngs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut replaced_streams: BTreeSet<String> = BTreeSet::new();

    for (overlay_family, files, _cosmetic) in &plans {
        for rel in files {
            if !map.is_empty() && is_other_map_file(rel, map) {
                continue;
            }
            let src = overlay_family.join(rel);
            if !src.is_file() {
                continue;
            }
            let dest = work_family.join(rel);
            if is_mergeable_manifest(rel) {
                apply_merged_manifest(rel, &src, &dest)?;
                continue;
            }
            replace_file_link(&src, &dest)?;
            let lower = rel.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("audio/streams/") {
                if let Some(stem) = rest.strip_suffix(".bin").or_else(|| rest.strip_suffix(".json")) {
                    if !stem.contains('/') {
                        replaced_streams.insert(stem.to_string());
                    }
                }
            }
            let (dir, name) = split_parent(rel);
            if name.eq_ignore_ascii_case("ktx2.json") {
                overridden_pngs.remove(dir);
            } else if lower.ends_with(".png") {
                overridden_pngs
                    .entry(dir.to_string())
                    .or_default()
                    .insert(name.to_ascii_lowercase());
            }
        }
    }

    for (dir, pngs) in overridden_pngs {
        let ktx_path = if dir.is_empty() {
            work_family.join("ktx2.json")
        } else {
            work_family.join(&dir).join("ktx2.json")
        };
        if ktx_path.is_file() {
            strip_ktx2_entries(&ktx_path, &pngs)?;
        }
    }

    if !replaced_streams.is_empty() {
        for bank in map_banks.difference(&replaced_banks) {
            let enh_manifest = work_family.join("audio/enhanced").join(bank).join("manifest.json");
            if enh_manifest.is_file() {
                strip_enhanced_streams(&enh_manifest, &replaced_streams)?;
            }
        }
    }

    write_new_file(&work.join(READY_MARKER), key.as_bytes())
}

fn safe_map_slug(map: &str) -> &str {
    if !map.is_empty()
        && map.len() <= 64
        && map.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        map
    } else {
        ""
    }
}

fn fnv1a_32(bytes: &[u8], mut hash: u32) -> u32 {
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn file_stamp(path: &Path) -> String {
    let Ok(meta) = fs::metadata(path) else {
        return "-".to_string();
    };
    let len = meta.len();
    let secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    format!("{len}:{secs}")
}

fn cache_key(
    base_family: &Path,
    family: GameFamily,
    map: &str,
    layers: &[OverlayLayer<'_>],
) -> String {
    let base_canon = base_family
        .canonicalize()
        .unwrap_or_else(|_| base_family.to_path_buf());
    let receipt_name = match family {
        GameFamily::Swbf1 => ".prepare.json",
        GameFamily::Swbf2 => ".prepare-swbf2.json",
    };
    let base_stamp = format!(
        "{}|{}|{}",
        file_stamp(&base_family.join(receipt_name)),
        file_stamp(&base_family.join(MOD_RECEIPT)),
        if map.is_empty() { "-".to_string() } else { file_stamp(&base_family.join("maps").join(map).join("map.json")) }
    );
    let mut parts = Vec::with_capacity(layers.len());
    for layer in layers {
        let mode = if layer.cosmetic_only { "c" } else { "f" };
        let hash = layer.record.prepared_hash.as_deref().unwrap_or("");
        let gen = layer.record.prepared_generation.unwrap_or(0);
        let stamp = if hash.is_empty() {
            file_stamp(&family_dir(&layer.prepared_dir, family).join(MOD_RECEIPT))
        } else {
            hash.to_string()
        };
        parts.push(format!("{mode}:{}@{gen}:{stamp}", layer.record.id));
    }
    format!(
        "v1|family={}|map={}|base={}|stamp={}|layers={}",
        family.as_str(),
        map,
        base_canon.display(),
        base_stamp,
        parts.join(",")
    )
}

fn is_safe_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.contains('\\')
        && !rel.contains(':')
        && Path::new(rel).components().all(|c| matches!(c, Component::Normal(_)))
}

fn collect_layer_files(
    overlay_family: &Path,
    cosmetic_only: bool,
) -> Result<(Vec<String>, BTreeSet<String>), String> {
    let receipt: OverlayReceipt = read_file(&overlay_family.join(MOD_RECEIPT), MAX_MANIFEST_BYTES)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();

    let mut files = Vec::new();
    if !receipt.overlay_files.is_empty() {
        for rel in receipt.overlay_files {
            if is_safe_rel_path(&rel)
                && rel != MOD_RECEIPT
                && rel != LOCK_FILE
                && !rel.starts_with(".locks/")
            {
                files.push(rel);
            }
        }
    } else {
        walk_regular_files(overlay_family, "", &mut files)?;
    }
    files.sort();
    files.dedup();
    if cosmetic_only {
        files.retain(|rel| is_cosmetic_path(rel));
    }

    let mut banks: BTreeSet<String> = receipt
        .replaced_banks
        .into_iter()
        .map(|b| b.to_ascii_lowercase())
        .filter(|b| !b.is_empty() && b != "streams" && b != "enhanced")
        .collect();
    for rel in &files {
        if let Some(rest) = rel.strip_prefix("audio/") {
            if let Some((bank, _)) = rest.split_once('/') {
                let lower = bank.to_ascii_lowercase();
                if lower != "streams" && lower != "enhanced" {
                    banks.insert(lower);
                }
            }
        }
    }
    Ok((files, banks))
}

fn walk_regular_files(root: &Path, rel: &str, out: &mut Vec<String>) -> Result<(), String> {
    let dir = if rel.is_empty() { root.to_path_buf() } else { root.join(rel) };
    let entries = fs::read_dir(&dir).map_err(|e| format!("Failed reading {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let child = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        if child == MOD_RECEIPT || child == LOCK_FILE || child == ".locks" || child.starts_with(".locks/") {
            continue;
        }
        if ft.is_dir() {
            walk_regular_files(root, &child, out)?;
        } else if ft.is_file() {
            out.push(child);
        }
    }
    Ok(())
}

fn is_cosmetic_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    COSMETIC_PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
}

fn is_other_map_file(rel: &str, map: &str) -> bool {
    let Some(rest) = rel.strip_prefix("maps/") else {
        return false;
    };
    let folder = rest.split('/').next().unwrap_or("");
    !folder.is_empty() && !folder.eq_ignore_ascii_case(map)
}

fn banks_for_map(base_family: &Path, map: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Ok(bytes) = read_file(&base_family.join("audio/index.json"), MAX_MANIFEST_BYTES) else {
        return out;
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return out;
    };
    if let Some(maps) = val.get("maps").and_then(Value::as_object) {
        if let Some(bank) = maps.get(map).and_then(Value::as_str) {
            out.insert(bank.to_ascii_lowercase());
        }
    }
    if let Some(missions) = val.get("missions").and_then(Value::as_object) {
        let prefix = map.to_ascii_lowercase();
        for (script, bank) in missions {
            let Some(bank_str) = bank.as_str() else {
                continue;
            };
            let s_low = script.to_ascii_lowercase();
            let b_low = bank_str.to_ascii_lowercase();
            if s_low.starts_with(&prefix) || b_low.starts_with(&prefix) {
                out.insert(b_low);
            }
        }
    }
    out
}

fn link_base(
    base_family: &Path,
    work_family: &Path,
    family: GameFamily,
    map: &str,
    map_banks: &BTreeSet<String>,
    replaced_banks: &BTreeSet<String>,
) -> Result<(), String> {
    let top_filter: &[&str] = match family {
        GameFamily::Swbf1 => SWBF1_LIBRARY_DIRS,
        GameFamily::Swbf2 => &[],
    };
    let mut enhanced_hardlink_ok = true;
    link_base_dir(
        base_family,
        work_family,
        "",
        top_filter,
        map,
        map_banks,
        replaced_banks,
        &mut enhanced_hardlink_ok,
    )
}

#[allow(clippy::too_many_arguments)]
fn link_base_dir(
    base: &Path,
    dest_root: &Path,
    rel: &str,
    top_filter: &[&str],
    map: &str,
    map_banks: &BTreeSet<String>,
    replaced_banks: &BTreeSet<String>,
    enhanced_hardlink_ok: &mut bool,
) -> Result<(), String> {
    let from = if rel.is_empty() { base.to_path_buf() } else { base.join(rel) };
    let mut entries: Vec<_> = fs::read_dir(&from)
        .map_err(|e| format!("Failed reading {}: {e}", from.display()))?
        .flatten()
        .collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if rel.is_empty() && kind.is_dir() && !top_filter.is_empty() && name != "maps" && !top_filter.contains(&name.as_str()) {
            continue;
        }
        let child = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if child == LOCK_FILE || child == ".locks" || child.starts_with(".locks/") || child == READY_MARKER {
            continue;
        }
        if kind.is_dir() {
            if child == "maps" && map.is_empty() {
                continue;
            }
            if rel == "maps" && !name.eq_ignore_ascii_case(map) {
                continue;
            }
            if child == "audio/enhanced" && (!*enhanced_hardlink_ok || map_banks.is_empty()) {
                continue;
            }
            if rel == "audio/enhanced" {
                let bank = name.to_ascii_lowercase();
                if replaced_banks.contains(&bank) || !map_banks.contains(&bank) {
                    continue;
                }
            }
            link_base_dir(
                base,
                dest_root,
                &child,
                top_filter,
                map,
                map_banks,
                replaced_banks,
                enhanced_hardlink_ok,
            )?;
        } else if kind.is_file() {
            let target = dest_root.join(&child);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
            }
            let in_enhanced = child.starts_with("audio/enhanced/");
            if fs::hard_link(entry.path(), &target).is_err() {
                if in_enhanced {
                    // Never copy thousands of Enhanced sound files across drives:
                    // Classic sound plays from the bank instead.
                    *enhanced_hardlink_ok = false;
                    return Ok(());
                }
                fs::copy(entry.path(), &target)
                    .map_err(|e| format!("Failed copying {}: {e}", entry.path().display()))?;
            }
        }
    }
    Ok(())
}

fn replace_file_link(src: &Path, dest: &Path) -> Result<(), String> {
    if dest.exists() {
        fs::remove_file(dest).map_err(|e| format!("Failed replacing {}: {e}", dest.display()))?;
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    if fs::hard_link(src, dest).is_err() {
        fs::copy(src, dest).map_err(|e| format!("Failed copying {}: {e}", src.display()))?;
    }
    Ok(())
}

fn write_new_file(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed creating {}: {e}", parent.display()))?;
    }
    let seq = WORK_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dest.with_file_name(format!(
        ".tmp-{}-{}-{seq}",
        dest.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    fs::write(&tmp, bytes).map_err(|e| format!("Failed writing {}: {e}", tmp.display()))?;
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("Failed replacing {}: {e}", dest.display())
    })
}

fn split_parent(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

fn is_mergeable_manifest(rel: &str) -> bool {
    matches!(
        rel,
        "audio/index.json"
            | "firstperson/manifest.json"
            | "common/hud/presentation.json"
            | "common/shell/load2.json"
            | "common/common.json"
            | "common/shell/shell.json"
            | "missions.json"
    )
}

fn apply_merged_manifest(rel: &str, src: &Path, dest: &Path) -> Result<(), String> {
    let over_bytes = read_file(src, MAX_MANIFEST_BYTES)
        .map_err(|e| format!("Failed reading {}: {e}", src.display()))?;
    if !dest.is_file() {
        return write_new_file(dest, &over_bytes);
    }
    let base_bytes = read_file(dest, MAX_MANIFEST_BYTES)
        .map_err(|e| format!("Failed reading {}: {e}", dest.display()))?;
    let mut base: Value = serde_json::from_slice(&base_bytes)
        .map_err(|e| format!("Invalid {}: {e}", dest.display()))?;
    let over: Value = serde_json::from_slice(&over_bytes)
        .map_err(|e| format!("Invalid {}: {e}", src.display()))?;

    match rel {
        "audio/index.json" => merge_object_maps(&mut base, &over, &["maps", "missions"], &[]),
        "firstperson/manifest.json" => merge_firstperson(&mut base, &over),
        "common/hud/presentation.json" => merge_object_maps(
            &mut base,
            &over,
            &["trees", "textures", "meshes", "languages", "bounds"],
            &[],
        ),
        "common/shell/load2.json" => merge_load2(&mut base, &over),
        "common/common.json" => merge_common_json(&mut base, &over),
        "common/shell/shell.json" => merge_shell_json(&mut base, &over),
        "missions.json" => merge_by_id_list(&mut base, &over, "missions"),
        _ => base = over,
    }

    let encoded = serde_json::to_vec(&base).map_err(|e| format!("Failed encoding {rel}: {e}"))?;
    write_new_file(dest, &encoded)
}

fn merge_map_entries(target: &mut Map<String, Value>, source: &Map<String, Value>) {
    for (k, v) in source {
        target.insert(k.clone(), v.clone());
    }
}

fn merge_object_maps(base: &mut Value, over: &Value, map_keys: &[&str], skip_keys: &[&str]) {
    let (Some(b), Some(o)) = (base.as_object_mut(), over.as_object()) else {
        *base = over.clone();
        return;
    };
    for (k, v) in o {
        if skip_keys.contains(&k.as_str()) {
            continue;
        }
        if map_keys.contains(&k.as_str()) {
            if let (Some(bo), Some(oo)) = (b.get_mut(k).and_then(Value::as_object_mut), v.as_object()) {
                merge_map_entries(bo, oo);
                continue;
            }
        }
        b.insert(k.clone(), v.clone());
    }
}

fn merge_firstperson(base: &mut Value, over: &Value) {
    merge_object_maps(
        base,
        over,
        &["rigs", "classes", "thirdPersonOnly", "textures", "banks", "cameraMotions"],
        &[],
    );
    let Some(b) = base.as_object_mut() else {
        return;
    };
    let Some(o) = over.as_object() else {
        return;
    };
    if let Some(over_classes) = o.get("classes").and_then(Value::as_object) {
        if let Some(tpo) = b.get_mut("thirdPersonOnly").and_then(Value::as_object_mut) {
            for key in over_classes.keys() {
                tpo.remove(key);
            }
        }
    }
    if let Some(over_tpo) = o.get("thirdPersonOnly").and_then(Value::as_object) {
        if let Some(classes) = b.get_mut("classes").and_then(Value::as_object_mut) {
            for key in over_tpo.keys() {
                classes.remove(key);
            }
        }
    }
}

fn merge_load2(base: &mut Value, over: &Value) {
    let (Some(b), Some(o)) = (base.as_object_mut(), over.as_object()) else {
        *base = over.clone();
        return;
    };
    if let Some(od) = o.get("display").and_then(Value::as_object) {
        if let Some(bd) = b.get_mut("display").and_then(Value::as_object_mut) {
            merge_map_entries(bd, od);
        } else {
            b.insert("display".into(), Value::Object(od.clone()));
        }
    }
    if let Some(om) = o.get("maps").and_then(Value::as_object) {
        if let Some(bm) = b.get_mut("maps").and_then(Value::as_object_mut) {
            merge_map_entries(bm, om);
        } else {
            b.insert("maps".into(), Value::Object(om.clone()));
        }
    }
    if let Some(lang) = o.get("language") {
        b.insert("language".into(), lang.clone());
    }
    if let Some(olangs) = o.get("languages").and_then(Value::as_object) {
        let blangs = b
            .entry("languages".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(blangs_obj) = blangs.as_object_mut() {
            for (lang, oval) in olangs {
                let entry = blangs_obj
                    .entry(lang.clone())
                    .or_insert_with(|| Value::Object(Map::new()));
                merge_object_maps(entry, oval, &["tips", "titles"], &[]);
            }
        }
    }
}

fn merge_common_json(base: &mut Value, over: &Value) {
    let list_keys = ["animSkeletons", "rasterHud"];
    merge_object_maps(
        base,
        over,
        &[
            "strings",
            "textures",
            "fonts",
            "animBanks",
            "holograms",
            "cameraMotions",
            "effects",
            "models",
            "animations",
        ],
        &list_keys,
    );
    if let (Some(b), Some(o)) = (base.as_object_mut(), over.as_object()) {
        for list_key in list_keys {
            if let Some(oa) = o.get(list_key).and_then(Value::as_array) {
                let entry = b
                    .entry(list_key.to_string())
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(ba) = entry.as_array_mut() {
                    for item in oa {
                        if !ba.contains(item) {
                            ba.push(item.clone());
                        }
                    }
                } else {
                    *entry = Value::Array(oa.clone());
                }
            }
        }
    }
}

fn merge_shell_json(base: &mut Value, over: &Value) {
    merge_object_maps(base, over, &["movies", "load", "textures", "strings"], &["maps"]);
    merge_by_id_list(base, over, "maps");
}

fn merge_by_id_list(base: &mut Value, over: &Value, key: &str) {
    let (Some(b), Some(o)) = (base.as_object_mut(), over.as_object()) else {
        return;
    };
    let Some(oa) = o.get(key).and_then(Value::as_array) else {
        return;
    };
    let entry = b
        .entry(key.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    let Some(ba) = entry.as_array_mut() else {
        *entry = Value::Array(oa.clone());
        return;
    };
    for item in oa {
        let id = item.get("id").and_then(Value::as_str);
        if let Some(id) = id {
            if let Some(pos) = ba.iter().position(|e| e.get("id").and_then(Value::as_str) == Some(id)) {
                ba[pos] = item.clone();
                continue;
            }
        }
        ba.push(item.clone());
    }
}

fn strip_ktx2_entries(ktx_path: &Path, pngs: &BTreeSet<String>) -> Result<(), String> {
    let bytes = read_file(ktx_path, MAX_MANIFEST_BYTES)
        .map_err(|e| format!("Failed reading {}: {e}", ktx_path.display()))?;
    let Ok(mut val) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(());
    };
    let Some(files) = val.get_mut("files").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let before = files.len();
    files.retain(|k, _| !pngs.contains(&k.to_ascii_lowercase()));
    if files.len() == before {
        return Ok(());
    }
    let encoded = serde_json::to_vec(&val).map_err(|e| format!("Failed encoding ktx2.json: {e}"))?;
    write_new_file(ktx_path, &encoded)
}

fn strip_enhanced_streams(manifest_path: &Path, streams: &BTreeSet<String>) -> Result<(), String> {
    let bytes = read_file(manifest_path, MAX_MANIFEST_BYTES)
        .map_err(|e| format!("Failed reading {}: {e}", manifest_path.display()))?;
    let Ok(mut val) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(());
    };
    let Some(map) = val.get_mut("streams").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let before = map.len();
    map.retain(|k, _| !streams.contains(&k.to_ascii_lowercase()));
    if map.len() == before {
        return Ok(());
    }
    let encoded =
        serde_json::to_vec(&val).map_err(|e| format!("Failed encoding enhanced manifest: {e}"))?;
    write_new_file(manifest_path, &encoded)
}

fn trim_cache(cache_dir: &Path, keep_slug: &str) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let reference = fs::metadata(cache_dir.join(keep_slug))
        .and_then(|m| m.modified())
        .unwrap_or(UNIX_EPOCH);
    let mut cached: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let path = entry.path();
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);
        if name.starts_with(".work-") || name.starts_with(".stale-") {
            if reference.duration_since(mtime).unwrap_or_default() > Duration::from_secs(60) {
                let _ = fs::remove_dir_all(&path);
            }
            continue;
        }
        if name == keep_slug {
            continue;
        }
        if path.is_dir() {
            cached.push((mtime, path));
        }
    }
    if cached.len() < MAX_CACHED_OVERLAYS {
        return;
    }
    cached.sort_by_key(|(t, _)| *t);
    let drop_count = (cached.len() + 1) - MAX_CACHED_OVERLAYS;
    for (_, path) in cached.into_iter().take(drop_count) {
        let _ = fs::remove_dir_all(path);
    }
}
