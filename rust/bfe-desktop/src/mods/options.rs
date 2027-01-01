//! Detection and preparation handoff for configurable mod options.
//!
//! Mods may either include an explicit `bfe-mod-options.json` at their `source/`
//! root or ship standard side-by-side backup archives, HUD aspect archives,
//! toggleable user scripts and skin flag packs that are detected automatically
//! from the unpacked files (never by running any program from the mod).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use bfe_content::mods::{
    ModConditionalOverlay, ModFileAction, ModFileSubstitution, ModOptionChoice, ModOptionGroup,
    ModOptionScope, SHADER_PATCH_LOOK_FILE, SHADER_PATCH_LOOK_OPTION,
};
use bfe_family::GameFamily;
use serde::{Deserialize, Serialize};

use crate::mods::archive_io::list_source_files;
use crate::mods::script_options::{
    inspect_load_save_lvl, inspect_skinchanger_lvl, SkinScriptFlag,
};

/// Receipt written by `tools/zero_mod_options.py` beside `.prepare-mod.json`.
pub const OPTIONS_RECEIPT: &str = ".prepare-mod-options.json";

/// Optional declarative manifest a mod author may include in `source/`.
pub const OPTIONS_MANIFEST: &str = "bfe-mod-options.json";

/// Maximum size of an options manifest or receipt read from disk (4 MiB).
const MAX_OPTIONS_BYTES: u32 = 4 * 1024 * 1024;

/// Maximum size of a compiled script archive inspected for options (128 MiB,
/// matching `bfe_script::ArchiveLimits::default`).
const MAX_SCRIPT_LVL_BYTES: u32 = 128 * 1024 * 1024;

/// Whether a `_lvl_pc`-relative path (lowercase) is an idle option backup file
/// that should be managed through mod options rather than treated as an active
/// stock replacement.
pub fn is_idle_option_backup(rel: &str) -> bool {
    let lower = rel.trim().replace('\\', "/").to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if ext == "bnk" && stem.starts_with("common_") && stem.len() > "common_".len() {
        return true;
    }
    if ext == "lvl"
        && (stem.ends_with("_ogvo") || stem.ends_with("_remvo") || stem.ends_with("-disable"))
    {
        return true;
    }
    false
}

/// Detects configurable option groups from an unpacked mod's `source/` folder.
///
/// Explicit `bfe-mod-options.json` manifests apply to either game (at the top of
/// `source/` or inside a wrapped mod folder). Automatic detection of 2005-only
/// layouts (audio backup pairs, HUD aspect packs, Shader Patch preset files,
/// `load_save` battle toggles, `user_script_9.lvl` and skin flags) runs only for
/// `GameFamily::Swbf2`. Audio reverts require backup pairs or a recognized package.
pub fn detect_mod_options(source_dir: &Path, family: GameFamily) -> Result<Vec<ModOptionGroup>, String> {
    if !source_dir.is_dir() {
        return Ok(Vec::new());
    }
    let manifest_path = source_dir.join(OPTIONS_MANIFEST);
    if manifest_path.is_file() {
        return read_manifest(&manifest_path);
    }

    let listing = list_source_files(source_dir)?;
    let mut all_files: BTreeMap<String, String> = BTreeMap::new();
    let mut lvl_pc_files: BTreeMap<String, String> = BTreeMap::new();
    let mut nested_manifest: Option<(usize, String)> = None;
    for entry in &listing.files {
        let lower = entry.rel_path.to_ascii_lowercase();
        let leaf = lower.rsplit('/').next().unwrap_or(&lower);
        if leaf == OPTIONS_MANIFEST {
            let depth = lower.matches('/').count();
            if nested_manifest.as_ref().is_none_or(|(best, _)| depth < *best) {
                nested_manifest = Some((depth, entry.rel_path.clone()));
            }
        }
        all_files
            .entry(lower.clone())
            .or_insert_with(|| entry.rel_path.clone());
        let parts: Vec<&str> = lower.split('/').collect();
        if let Some(idx) = parts.iter().position(|p| *p == "_lvl_pc") {
            if idx + 1 < parts.len() {
                let under = parts[idx + 1..].join("/");
                lvl_pc_files
                    .entry(under)
                    .or_insert_with(|| entry.rel_path.clone());
                continue;
            }
        }
        // Also recognize bare top-level sound/ or side/skinchanger/ trees.
        for prefix in ["sound/", "side/skinchanger/"] {
            if let Some(pos) = lower.find(prefix) {
                if pos == 0 || lower.as_bytes()[pos - 1] == b'/' {
                    lvl_pc_files
                        .entry(lower[pos..].to_string())
                        .or_insert_with(|| entry.rel_path.clone());
                }
            }
        }
        if leaf == "user_script_9.lvl" || leaf == "user_script_9-disable.lvl" {
            lvl_pc_files
                .entry(leaf.to_string())
                .or_insert_with(|| entry.rel_path.clone());
        }
    }

    if let Some((_, rel)) = nested_manifest {
        return read_manifest(&source_dir.join(rel));
    }

    // All built-in auto-detectors target 2005-only layouts; never emit them on 2004 mods.
    if family != GameFamily::Swbf2 {
        return Ok(Vec::new());
    }

    // Manual installs may leave the configurator out. Require the complete
    // sound pack layout before offering the library as a substitute.
    let audio_pack = ["common.bnk", "gal.lvl", "global.lvl", "hot.lvl", "myg.lvl", "pol.lvl", "tat.lvl"]
        .iter().all(|name| lvl_pc_files.contains_key(&format!("sound/{name}")));
    let stock_audio = audio_pack || all_files.keys().any(|lower| {
        lower.starts_with("bf2rconfigurator/") || lower.contains("/bf2rconfigurator/")
    });

    let mut groups = Vec::new();
    if let Some(group) = detect_sound_effects(&lvl_pc_files, stock_audio) {
        groups.push(group);
    }
    if let Some(group) = detect_voice_over(&lvl_pc_files, stock_audio) {
        groups.push(group);
    }
    if let Some(group) = detect_hud_layout(&all_files) {
        groups.push(group);
    }
    if let Some(group) = detect_shader_patch_look(&all_files) {
        groups.push(group);
    }
    groups.extend(detect_battle_settings(source_dir, &all_files));
    let has_script9 = if let Some(group) = detect_user_script_9(&lvl_pc_files) {
        groups.push(group);
        true
    } else {
        false
    };
    if has_script9 || !lvl_pc_files.contains_key("user_script_9-disable.lvl") {
        groups.extend(detect_skinchanger_options(source_dir, &lvl_pc_files, has_script9));
    }

    Ok(groups)
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ManifestDoc {
    List(Vec<ModOptionGroup>),
    Wrapped { options: Vec<ModOptionGroup> },
}

fn read_manifest(path: &Path) -> Result<Vec<ModOptionGroup>, String> {
    let bytes = bfe_content::files::read_file(path, MAX_OPTIONS_BYTES)
        .map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    let parsed: ManifestDoc = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Invalid {}: {e}", path.display()))?;
    let groups = match parsed {
        ManifestDoc::List(v) => v,
        ManifestDoc::Wrapped { options } => options,
    };
    // A manifest cannot opt into the game's label translations, even if it
    // contains a copy of a previously detected option.
    let mut groups = groups;
    groups.retain(|g| !g.id.is_empty() && !g.choices.is_empty());
    for group in &mut groups { group.generated = false; }
    Ok(groups)
}

fn choice(
    id: &str,
    label: &str,
    description: &str,
    files: Vec<ModFileSubstitution>,
) -> ModOptionChoice {
    ModOptionChoice {
        id: id.to_string(),
        label: label.to_string(),
        description: description.to_string(),
        files,
        prepared_overlay: None,
        omit_prepared: Vec::new(),
        restore_stock_banks: Vec::new(),
        conditional_overlays: Vec::new(),
    }
}

fn detect_sound_effects(
    lvl_pc_files: &BTreeMap<String, String>,
    stock_audio: bool,
) -> Option<ModOptionGroup> {
    if !lvl_pc_files.contains_key("sound/common.bnk") {
        return None;
    }
    let target = "data/_lvl_pc/sound/common.bnk".to_string();
    if let Some(og_src) = lvl_pc_files.get("sound/common_og.bnk") {
        return Some(ModOptionGroup {
            generated: true,
            id: "sound-effects".into(),
            label: "Sound effects".into(),
            section: "Audio".into(),
            description: "Switch between the mod's sound effects bank and the original 2005 sounds.".into(),
            scope: ModOptionScope::PlayerChoice,
            requires_option: None,
            default: "mod-pack".into(),
            choices: vec![
                choice(
                    "mod-pack",
                    "Mod pack",
                    "Use the mod's updated weapon, unit and battle sound effects.",
                    vec![ModFileSubstitution {
                        target: target.clone(),
                        action: ModFileAction::KeepMod,
                    }],
                ),
                choice(
                    "original",
                    "Original 2005",
                    "Keep the original 2005 common sound effects bank.",
                    vec![ModFileSubstitution {
                        target,
                        action: ModFileAction::UseModFile {
                            source: og_src.clone(),
                        },
                    }],
                ),
            ],
        });
    }
    if let Some(alt) = lvl_pc_files.iter().find_map(|(rel, exact)| {
        let rest = rel.strip_prefix("sound/common_")?;
        rest.ends_with(".bnk").then_some(exact.clone())
    }) {
        return Some(ModOptionGroup {
            generated: true,
            id: "sound-effects".into(),
            label: "Sound effects".into(),
            section: "Audio".into(),
            description: "Switch between the mod's sound effects bank and the original 2005 sounds.".into(),
            scope: ModOptionScope::PlayerChoice,
            requires_option: None,
            default: "original".into(),
            choices: vec![
                choice(
                    "original",
                    "Original 2005",
                    "Keep the original 2005 common sound effects bank.",
                    vec![ModFileSubstitution {
                        target: target.clone(),
                        action: ModFileAction::KeepMod,
                    }],
                ),
                choice(
                    "mod-pack",
                    "Mod pack",
                    "Use the mod's updated weapon, unit and battle sound effects.",
                    vec![ModFileSubstitution {
                        target,
                        action: ModFileAction::UseModFile { source: alt },
                    }],
                ),
            ],
        });
    }
    if !stock_audio {
        return None;
    }
    // Companion configurator package without bundled stock copies: revert via the base library.
    Some(ModOptionGroup {
        generated: true,
        id: "sound-effects".into(),
        label: "Sound effects".into(),
        section: "Audio".into(),
        description: "Switch between the mod's sound effects bank and the original 2005 sounds.".into(),
        scope: ModOptionScope::PlayerChoice,
        requires_option: None,
        default: "mod-pack".into(),
        choices: vec![
            choice(
                "mod-pack",
                "Mod pack",
                "Use the mod's updated weapon, unit and battle sound effects.",
                vec![ModFileSubstitution {
                    target: target.clone(),
                    action: ModFileAction::KeepMod,
                }],
            ),
            choice(
                "original",
                "Original 2005",
                "Keep the original 2005 common sound effects bank.",
                vec![ModFileSubstitution {
                    target,
                    action: ModFileAction::UseStock,
                }],
            ),
        ],
    })
}

fn detect_voice_over(
    lvl_pc_files: &BTreeMap<String, String>,
    stock_audio: bool,
) -> Option<ModOptionGroup> {
    let stems = ["gal", "global", "myg"];
    let mut og_pairs = Vec::new();
    let mut mod_pairs = Vec::new();
    for stem in stems {
        let active = format!("sound/{stem}.lvl");
        if !lvl_pc_files.contains_key(&active) {
            continue;
        }
        let target = format!("data/_lvl_pc/{active}");
        if let Some(og_src) = lvl_pc_files.get(&format!("sound/{stem}_ogvo.lvl")) {
            og_pairs.push((target.clone(), og_src.clone()));
        } else if let Some(mod_src) = lvl_pc_files.get(&format!("sound/{stem}_remvo.lvl")) {
            mod_pairs.push((target, mod_src.clone()));
        }
    }
    if !og_pairs.is_empty() {
        let keep_files = og_pairs
            .iter()
            .map(|(target, _)| ModFileSubstitution {
                target: target.clone(),
                action: ModFileAction::KeepMod,
            })
            .collect();
        let orig_files = og_pairs
            .into_iter()
            .map(|(target, source)| ModFileSubstitution {
                target,
                action: ModFileAction::UseModFile { source },
            })
            .collect();
        return Some(ModOptionGroup {
            generated: true,
            id: "clone-voice-over".into(),
            label: "Battle voice-over".into(),
            section: "Audio".into(),
            description: "Choose battle voices across factions. Mod recordings override translated lines. Music stays unchanged.".into(),
            scope: ModOptionScope::PlayerChoice,
            requires_option: None,
            default: "mod-pack".into(),
            choices: vec![
                choice(
                    "mod-pack",
                    "Mod pack",
                    "Use the mod's alternate battle voices.",
                    keep_files,
                ),
                choice(
                    "original",
                    "Original 2005",
                    "Use the original 2005 voices and available translations.",
                    orig_files,
                ),
            ],
        });
    }
    if !mod_pairs.is_empty() {
        let keep_files = mod_pairs
            .iter()
            .map(|(target, _)| ModFileSubstitution {
                target: target.clone(),
                action: ModFileAction::KeepMod,
            })
            .collect();
        let alt_files = mod_pairs
            .into_iter()
            .map(|(target, source)| ModFileSubstitution {
                target,
                action: ModFileAction::UseModFile { source },
            })
            .collect();
        return Some(ModOptionGroup {
            generated: true,
            id: "clone-voice-over".into(),
            label: "Battle voice-over".into(),
            section: "Audio".into(),
            description: "Choose battle voices across factions. Mod recordings override translated lines. Music stays unchanged.".into(),
            scope: ModOptionScope::PlayerChoice,
            requires_option: None,
            default: "original".into(),
            choices: vec![
                choice(
                    "original",
                    "Original 2005",
                    "Use the original 2005 voices and available translations.",
                    keep_files,
                ),
                choice(
                    "mod-pack",
                    "Mod pack",
                    "Use the mod's alternate battle voices.",
                    alt_files,
                ),
            ],
        });
    }
    // Companion configurator package replacing all three voice-over archives without bundled
    // stock copies: "Original 2005" reverts them directly via the base library.
    if !stock_audio
        || !stems
            .iter()
            .all(|stem| lvl_pc_files.contains_key(&format!("sound/{stem}.lvl")))
    {
        return None;
    }
    let active_targets: Vec<String> = stems
        .iter()
        .map(|stem| format!("data/_lvl_pc/sound/{stem}.lvl"))
        .collect();
    let keep_files = active_targets
        .iter()
        .map(|target| ModFileSubstitution {
            target: target.clone(),
            action: ModFileAction::KeepMod,
        })
        .collect();
    let stock_files = active_targets
        .into_iter()
        .map(|target| ModFileSubstitution {
            target,
            action: ModFileAction::UseStock,
        })
        .collect();
    Some(ModOptionGroup {
        generated: true,
        id: "clone-voice-over".into(),
        label: "Battle voice-over".into(),
        section: "Audio".into(),
        description: "Choose battle voices across factions. Mod recordings override translated lines. Music stays unchanged.".into(),
        scope: ModOptionScope::PlayerChoice,
        requires_option: None,
        default: "mod-pack".into(),
        choices: vec![
            choice(
                "mod-pack",
                "Mod pack",
                "Use the mod's alternate battle voices.",
                keep_files,
            ),
            choice(
                "original",
                "Original 2005",
                "Use the original 2005 voices and available translations.",
                stock_files,
            ),
        ],
    })
}

fn battle_toggle_group(
    id: &str,
    label: &str,
    description: &str,
    scope: ModOptionScope,
    default_on: bool,
) -> ModOptionGroup {
    ModOptionGroup {
        generated: true,
        id: id.into(),
        label: label.into(),
        section: "Battle".into(),
        description: description.into(),
        scope,
        requires_option: None,
        default: if default_on { "on".into() } else { "off".into() },
        choices: vec![
            choice("on", "On", "", Vec::new()),
            choice("off", "Off", "", Vec::new()),
        ],
    }
}

/// The `load_save` tags with a consumer, in lower case.
const BATTLE_SETTINGS: [&str; 5] = ["aihero", "herovo", "customcolor", "awardeffects", "awardweapons"];

fn battle_setting_group(tag: &str, default_on: bool) -> Option<ModOptionGroup> {
    // Known friendly metadata; defaults always come from `load_save`.
    // `awardEffects` stays PlayerChoice because `ff_CommandRemoveAwardEffects` modifies
    // only the three visual aura particle properties (`BuffHealthEffect`,
    // `BuffOffenseEffect`, `BuffDefenseEffect`), never combat values.
    Some(match tag {
        "aihero" => battle_toggle_group(
            "ai-heroes",
            "AI heroes",
            "Allow AI teammates and enemies to play as heroes. Server decides online.",
            ModOptionScope::ServerChoice,
            default_on,
        ),
        "herovo" => battle_toggle_group(
            "hero-voice-over",
            "Hero voice-over",
            "Play hero voice lines during battle.",
            ModOptionScope::PlayerChoice,
            default_on,
        ),
        "customcolor" => battle_toggle_group(
            "custom-map-color",
            "Custom map list colours",
            "Use each add-on's map name colours in Instant Action and Host a Server.",
            ModOptionScope::PlayerChoice,
            default_on,
        ),
        "awardeffects" => battle_toggle_group(
            "award-effects",
            "Award and buff effects",
            "Show the visual aura particle effects of award buffs.",
            ModOptionScope::PlayerChoice,
            default_on,
        ),
        "awardweapons" => battle_toggle_group(
            "award-weapons",
            "Award weapons",
            "Allow earning award weapons during battle. Server decides online.",
            ModOptionScope::ServerChoice,
            default_on,
        ),
        // A new load_save tag needs a consumer before it can be offered.
        _ => return None,
    })
}

fn detect_battle_settings(
    source_dir: &Path,
    all_files: &BTreeMap<String, String>,
) -> Vec<ModOptionGroup> {
    // Prefer `interface_controller.lvl` (which carries `load_save`), then `ingame_controller.lvl`.
    let mut candidates: Vec<&String> = Vec::new();
    for suffix in ["scripts/interface_controller.lvl", "scripts/ingame_controller.lvl"] {
        for (lower, exact) in all_files {
            if lower == suffix || lower.ends_with(&format!("/{suffix}")) {
                candidates.push(exact);
            }
        }
    }
    let mut parsed = Vec::new();
    for rel in candidates {
        let Ok(bytes) = bfe_content::files::read_file(&source_dir.join(rel), MAX_SCRIPT_LVL_BYTES)
        else {
            continue;
        };
        if let Ok(settings) = inspect_load_save_lvl(&bytes) {
            if !settings.is_empty() {
                parsed = settings;
                break;
            }
        }
    }
    if parsed.is_empty() {
        return Vec::new();
    }

    let mut groups = Vec::new();
    for setting in parsed {
        let lower = setting.tag.to_ascii_lowercase();
        if lower == "savespoptions" {
            // 2005 shell menu persistence only; Battlefront Eternal handles menus natively.
            continue;
        }
        if let Some(group) = battle_setting_group(&lower, setting.default_on) {
            groups.push(group);
        }
    }
    groups
}

fn detect_hud_layout(all_files: &BTreeMap<String, String>) -> Option<ModOptionGroup> {
    let mut by_dir: BTreeMap<String, BTreeMap<&'static str, String>> = BTreeMap::new();
    for (lower, exact) in all_files {
        let (dir, leaf) = lower.rsplit_once('/').unwrap_or(("", lower.as_str()));
        let variant = match leaf {
            "hud_16x09.lvl" => "16x9",
            "hud_16x10.lvl" => "16x10",
            "hud_04x03.lvl" => "4x3",
            _ => continue,
        };
        by_dir
            .entry(dir.to_string())
            .or_default()
            .insert(variant, exact.clone());
    }
    let variants = by_dir.into_values().find(|m| m.len() >= 2)?;
    let target = "data/_lvl_pc/ingame.lvl";
    let mut choices = Vec::new();
    for (id, label, desc) in [
        ("16x9", "16:9 Widescreen", "Widescreen 16:9 battle HUD layout."),
        ("16x10", "16:10 Widescreen", "Widescreen 16:10 battle HUD layout."),
        ("4x3", "4:3 Classic", "Classic 4:3 battle HUD layout."),
    ] {
        if let Some(src) = variants.get(id) {
            choices.push(choice(
                id,
                label,
                desc,
                vec![ModFileSubstitution {
                    target: target.into(),
                    action: ModFileAction::UseModFile {
                        source: src.clone(),
                    },
                }],
            ));
        }
    }
    choices.push(choice(
        "auto",
        "Automatic",
        "Use the closest available HUD layout for the window when a battle starts.",
        Vec::new(),
    ));
    choices.push(choice(
        "original",
        "Original 2005",
        "Use the original 2005 battle HUD layout.",
        vec![ModFileSubstitution {
            target: target.into(),
            action: ModFileAction::UseStock,
        }],
    ));
    let default = if variants.contains_key("16x9") {
        "16x9".to_string()
    } else {
        choices[0].id.clone()
    };
    Some(ModOptionGroup {
        generated: true,
        id: "hud-layout".into(),
        label: "HUD layout".into(),
        section: "Interface".into(),
        description: "Choose the aspect layout of the in-battle HUD.".into(),
        scope: ModOptionScope::PlayerChoice,
        requires_option: None,
        default,
        choices,
    })
}

/// The player's switch for a mod's Shader Patch look, when the mod has the settings preparation
/// draws it from (`prepare::shader_patch_settings`: a `shader patch.yml` or an effects config,
/// `*.spfx`, anywhere in its folder). Off leaves the prepared look out of every battle.
fn detect_shader_patch_look(all_files: &BTreeMap<String, String>) -> Option<ModOptionGroup> {
    let has_shader_patch = all_files.keys().any(|lower| {
        let leaf = lower.rsplit('/').next().unwrap_or(lower.as_str());
        leaf == crate::mods::prepare::SHADER_PATCH_SETTINGS || leaf.ends_with(".spfx")
    });
    if !has_shader_patch {
        return None;
    }
    let mut off = choice(
        "off",
        "Off",
        "Disable the mod's Shader Patch post-processing preset.",
        Vec::new(),
    );
    off.omit_prepared = vec![SHADER_PATCH_LOOK_FILE.to_string()];
    Some(ModOptionGroup {
        generated: true,
        id: SHADER_PATCH_LOOK_OPTION.into(),
        label: "Shader Patch look".into(),
        section: "Visuals".into(),
        description: "Apply the mod's Shader Patch post-processing preset in battle.".into(),
        scope: ModOptionScope::PlayerChoice,
        requires_option: None,
        default: "on".into(),
        choices: vec![
            choice(
                "on",
                "On",
                "Use the mod's Shader Patch lighting and post-processing preset.",
                Vec::new(),
            ),
            off,
        ],
    })
}

fn detect_user_script_9(lvl_pc_files: &BTreeMap<String, String>) -> Option<ModOptionGroup> {
    let target = "data/_lvl_pc/user_script_9.lvl".to_string();
    if lvl_pc_files.contains_key("user_script_9.lvl") {
        return Some(ModOptionGroup {
            generated: true,
            id: "user-script-9".into(),
            label: "Extra unit script".into(),
            section: "Scripts".into(),
            description: "Runs the mod's unit script for map-matched skins, custom props and hero rules. Server decides online.".into(),
            scope: ModOptionScope::ServerChoice,
            requires_option: None,
            default: "on".into(),
            choices: vec![
                choice(
                    "on",
                    "On",
                    "Enable the extra unit script (default).",
                    vec![ModFileSubstitution {
                        target: target.clone(),
                        action: ModFileAction::KeepMod,
                    }],
                ),
                choice(
                    "off",
                    "Off",
                    "Disable user_script_9 and use standard unit rules.",
                    vec![ModFileSubstitution {
                        target,
                        action: ModFileAction::Disable,
                    }],
                ),
            ],
        });
    }
    // A renamed, disabled script is a backup. It is absent from the
    // preparation target map, so no rules exist for an "On" choice.
    None
}

fn skin_flag(name: &str, present: bool) -> ModFileSubstitution {
    ModFileSubstitution {
        target: format!("data/_lvl_pc/side/skinchanger/{name}.txt"),
        action: ModFileAction::FlagFile { present },
    }
}

/// Housekeeping `.txt` names that sometimes sit inside `side/Skinchanger/` and
/// are not skin flags unless `user_script_9.lvl` explicitly checks them.
const HOUSEKEEPING_TXT_STEMS: &[&str] = &[
    "update",
    "readme",
    "changelog",
    "credits",
    "license",
    "licence",
    "notes",
    "info",
];

#[derive(Debug, Clone)]
struct DiscoveredFlag {
    /// Canonical spelling of the flag stem (from script or marker file).
    key: String,
    /// Present/disabled default when a marker `.txt` / `-Disable.txt` file ships in `source/`.
    shipped_present: Option<bool>,
    /// Static bytecode analysis from `user_script_9.lvl`, when present.
    script: Option<SkinScriptFlag>,
}

impl DiscoveredFlag {
    /// Scope determined strictly from bytecode analysis: `PlayerChoice` only
    /// when a readable script branch modifies exclusively look-only properties.
    fn scope(&self) -> ModOptionScope {
        match &self.script {
            Some(flag) if flag.look_only => ModOptionScope::PlayerChoice,
            _ => ModOptionScope::ServerChoice,
        }
    }
}

const SERVER_NOTE: &str = " Server decides online.";

fn with_server_note(base: &str, scope: ModOptionScope) -> String {
    if scope == ModOptionScope::ServerChoice && !base.to_ascii_lowercase().contains("server") {
        format!("{base}{SERVER_NOTE}")
    } else {
        base.to_string()
    }
}

fn slugify_flag_id(key: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in key.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "flag".into()
    } else {
        out
    }
}

/// Formats an unknown flag key such as `"NewHeroSkin"` or `"aayla_tcw"` into a
/// readable option label (`"New Hero Skin"`, `"Aayla Tcw"` / `"CIS Commando"`).
fn humanize_flag_key(key: &str) -> String {
    let mut words: Vec<String> = Vec::new();
    for raw_part in key.split(|c: char| !c.is_ascii_alphanumeric()) {
        if raw_part.is_empty() {
            continue;
        }
        let chars: Vec<char> = raw_part.chars().collect();
        let mut start = 0usize;
        for i in 1..chars.len() {
            let prev = chars[i - 1];
            let curr = chars[i];
            let next = chars.get(i + 1).copied();
            let split = (prev.is_ascii_lowercase() && curr.is_ascii_uppercase())
                || (prev.is_ascii_digit() && curr.is_ascii_uppercase())
                || (prev.is_ascii_uppercase()
                    && curr.is_ascii_uppercase()
                    && next.is_some_and(|n| n.is_ascii_lowercase()));
            if split {
                words.push(chars[start..i].iter().collect());
                start = i;
            }
        }
        words.push(chars[start..].iter().collect());
    }
    if words.is_empty() {
        return key.to_string();
    }
    words
        .into_iter()
        .map(|w| {
            if w.chars().all(|c| c.is_ascii_lowercase()) {
                let mut chs = w.chars();
                match chs.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chs.as_str()),
                    None => w,
                }
            } else {
                w
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn discover_skinchanger_flags(
    source_dir: &Path,
    lvl_pc_files: &BTreeMap<String, String>,
) -> BTreeMap<String, DiscoveredFlag> {
    let mut script_flags: BTreeMap<String, SkinScriptFlag> = BTreeMap::new();
    if let Some(script_rel) = lvl_pc_files
        .get("user_script_9.lvl")
        .or_else(|| lvl_pc_files.get("user_script_9-disable.lvl"))
    {
        if let Ok(bytes) =
            bfe_content::files::read_file(&source_dir.join(script_rel), MAX_SCRIPT_LVL_BYTES)
        {
            if let Ok(parsed) = inspect_skinchanger_lvl(&bytes) {
                script_flags = parsed;
            }
        }
    }

    // Collect shipped `side/Skinchanger/<Key>.txt` and `<Key>-Disable.txt` markers.
    let mut discovered: BTreeMap<String, DiscoveredFlag> = BTreeMap::new();
    for (lower, exact) in lvl_pc_files {
        let Some(rest_lower) = lower.strip_prefix("side/skinchanger/") else {
            continue;
        };
        if rest_lower.contains('/') || !rest_lower.ends_with(".txt") {
            continue;
        }
        let leaf_exact = exact.rsplit('/').next().unwrap_or(exact.as_str());
        let stem_len = leaf_exact.len().saturating_sub(4);
        let exact_stem = &leaf_exact[..stem_len];
        let lower_stem = exact_stem.to_ascii_lowercase();
        if lower_stem.is_empty() {
            continue;
        }
        if HOUSEKEEPING_TXT_STEMS.contains(&lower_stem.as_str())
            && !script_flags.contains_key(&lower_stem)
        {
            continue;
        }

        // If `user_script_9.lvl` literally checks this `-Disable` file via `== 0`
        // (such as `Auto-Legions-REP-Disable.txt`), keep it under its literal key.
        let literal_disable = script_flags
            .get(&lower_stem)
            .is_some_and(|s| s.checks_when_absent);
        let (base_lower, base_exact, present) = if !literal_disable
            && lower_stem.ends_with("-disable")
            && exact_stem.len() > "-disable".len()
        {
            let cut = exact_stem.len() - "-disable".len();
            let base = &exact_stem[..cut];
            (base.to_ascii_lowercase(), base.to_string(), false)
        } else {
            (lower_stem, exact_stem.to_string(), true)
        };

        discovered
            .entry(base_lower)
            .and_modify(|entry| {
                // If both `<Key>.txt` and `<Key>-Disable.txt` ship, `<Key>.txt` wins.
                if present {
                    entry.key = base_exact.clone();
                    entry.shipped_present = Some(true);
                }
            })
            .or_insert(DiscoveredFlag {
                key: base_exact,
                shipped_present: Some(present),
                script: None,
            });
    }

    // Merge every flag checked by `user_script_9.lvl`.
    for (lower, sflag) in script_flags {
        // Internal always-true script guards (`if ScriptCB_IsFileExist("...\\x.txt") == 0`)
        // that neither end in `-disable` nor ship as a marker file are not player flags.
        if sflag.checks_when_absent
            && !lower.ends_with("-disable")
            && !discovered.contains_key(&lower)
        {
            continue;
        }
        discovered
            .entry(lower)
            .and_modify(|entry| {
                entry.key = sflag.key.clone();
                entry.script = Some(sflag.clone());
            })
            .or_insert(DiscoveredFlag {
                key: sflag.key.clone(),
                shipped_present: None,
                script: Some(sflag),
            });
    }

    discovered
}

struct FactionGroupSpec<'a> {
    id: &'a str,
    label: &'a str,
    description: &'a str,
    auto_disable_flag: &'a str,
    skins: &'a [(&'a str, &'a str, &'a str)],
    aliases: &'a [(&'a str, &'a str)],
}

fn build_faction_group(
    spec: &FactionGroupSpec<'_>,
    requires_option: Option<(String, String)>,
    discovered: &BTreeMap<String, DiscoveredFlag>,
    consumed: &mut BTreeSet<String>,
) -> Option<ModOptionGroup> {
    let auto_lower = spec.auto_disable_flag.to_ascii_lowercase();
    let auto_key = discovered
        .get(&auto_lower)
        .map(|f| f.key.as_str())
        .unwrap_or(spec.auto_disable_flag);

    let mut matched: Vec<(&str, &str, &DiscoveredFlag, String)> = Vec::new();
    for &(choice_id, choice_label, flag_key) in spec.skins {
        let lower = flag_key.to_ascii_lowercase();
        if let Some(flag) = discovered.get(&lower) {
            matched.push((choice_id, choice_label, flag, lower));
        }
    }
    if matched.is_empty() {
        return None;
    }

    consumed.insert(auto_lower.clone());
    for (_, _, _, lower) in &matched {
        consumed.insert(lower.clone());
    }
    for &(alias, canonical) in spec.aliases {
        let canon_lower = canonical.to_ascii_lowercase();
        let alias_lower = alias.to_ascii_lowercase();
        if consumed.contains(&canon_lower) && discovered.contains_key(&alias_lower) {
            consumed.insert(alias_lower);
        }
    }

    let mut scope = discovered
        .get(&auto_lower)
        .map(DiscoveredFlag::scope)
        .unwrap_or(ModOptionScope::PlayerChoice);
    let mut default_id = "auto".to_string();
    let mut choices = Vec::with_capacity(matched.len() + 1);
    choices.push(choice(
        "auto",
        "Auto by map",
        "Match unit appearances automatically to each battle.",
        vec![skin_flag(auto_key, false)],
    ));
    for (choice_id, choice_label, flag, _) in matched {
        if flag.scope() == ModOptionScope::ServerChoice {
            scope = ModOptionScope::ServerChoice;
        }
        if default_id == "auto" && flag.shipped_present == Some(true) {
            default_id = choice_id.to_string();
        }
        choices.push(choice(
            choice_id,
            choice_label,
            "",
            vec![skin_flag(auto_key, true), skin_flag(&flag.key, true)],
        ));
    }

    Some(ModOptionGroup {
        generated: true,
        id: spec.id.into(),
        label: spec.label.into(),
        section: "Skins".into(),
        description: with_server_note(spec.description, scope),
        scope,
        requires_option,
        default: default_id,
        choices,
    })
}

fn build_known_skin_toggle(
    id: &str,
    label: &str,
    description: &str,
    flag_key: &str,
    requires_option: Option<(String, String)>,
    discovered: &BTreeMap<String, DiscoveredFlag>,
    consumed: &mut BTreeSet<String>,
) -> Option<ModOptionGroup> {
    let lower = flag_key.to_ascii_lowercase();
    let flag = discovered.get(&lower)?;
    consumed.insert(lower);
    let scope = flag.scope();
    let default = if flag.shipped_present == Some(true) {
        "on"
    } else {
        "off"
    };
    Some(ModOptionGroup {
        generated: true,
        id: id.into(),
        label: label.into(),
        section: "Skins".into(),
        description: with_server_note(description, scope),
        scope,
        requires_option,
        default: default.into(),
        choices: vec![
            choice("off", "Off", "", vec![skin_flag(&flag.key, false)]),
            choice("on", "On", "", vec![skin_flag(&flag.key, true)]),
        ],
    })
}

fn build_hero_group(
    id: &str,
    label: &str,
    description: &str,
    requires_option: Option<(String, String)>,
    skins: &[(&str, &str, &str)],
    discovered: &BTreeMap<String, DiscoveredFlag>,
    consumed: &mut BTreeSet<String>,
) -> Option<ModOptionGroup> {
    let mut matched: Vec<(&str, &str, &DiscoveredFlag, String)> = Vec::new();
    for &(choice_id, choice_label, flag_key) in skins {
        let lower = flag_key.to_ascii_lowercase();
        if let Some(flag) = discovered.get(&lower) {
            matched.push((choice_id, choice_label, flag, lower));
        }
    }
    if matched.is_empty() {
        return None;
    }
    let mut scope = ModOptionScope::PlayerChoice;
    let mut default_id = "default".to_string();
    let mut choices = Vec::with_capacity(matched.len() + 1);
    choices.push(choice("default", "Default", "", Vec::new()));
    for (choice_id, choice_label, flag, lower) in matched {
        consumed.insert(lower);
        if flag.scope() == ModOptionScope::ServerChoice {
            scope = ModOptionScope::ServerChoice;
        }
        if default_id == "default" && flag.shipped_present == Some(true) {
            default_id = choice_id.to_string();
        }
        choices.push(choice(
            choice_id,
            choice_label,
            "",
            vec![skin_flag(&flag.key, true)],
        ));
    }
    Some(ModOptionGroup {
        generated: true,
        id: id.into(),
        label: label.into(),
        section: "Hero Skins".into(),
        description: with_server_note(description, scope),
        scope,
        requires_option,
        default: default_id,
        choices,
    })
}

fn build_vehicle_group(
    id: &str,
    label: &str,
    description: &str,
    flag_key: &str,
    requires_option: Option<(String, String)>,
    discovered: &BTreeMap<String, DiscoveredFlag>,
    consumed: &mut BTreeSet<String>,
) -> Option<ModOptionGroup> {
    let lower = flag_key.to_ascii_lowercase();
    let flag = discovered.get(&lower)?;
    consumed.insert(lower);
    let scope = flag.scope();
    let default = if flag.shipped_present == Some(true) {
        "original"
    } else {
        "mod-pack"
    };
    Some(ModOptionGroup {
        generated: true,
        id: id.into(),
        label: label.into(),
        section: "Vehicles".into(),
        description: with_server_note(description, scope),
        scope,
        requires_option,
        default: default.into(),
        choices: vec![
            choice("mod-pack", "Mod pack", "", vec![skin_flag(&flag.key, false)]),
            choice(
                "original",
                "Original 2005",
                "",
                vec![skin_flag(&flag.key, true)],
            ),
        ],
    })
}

fn build_unknown_flag_group(
    lower: &str,
    flag: &DiscoveredFlag,
    requires_option: Option<(String, String)>,
) -> ModOptionGroup {
    let scope = flag.scope();
    let inverted_disable = flag
        .script
        .as_ref()
        .is_some_and(|s| s.checks_when_absent)
        && lower.ends_with("-disable")
        && flag.key.len() > "-disable".len();

    let display_stem = if inverted_disable {
        &flag.key[..flag.key.len() - "-disable".len()]
    } else {
        flag.key.as_str()
    };
    let label = humanize_flag_key(display_stem);
    let id = format!("{UNKNOWN_FLAG}{}", slugify_flag_id(display_stem));
    let sentence = if scope == ModOptionScope::PlayerChoice { LOOK_FLAG } else { SERVER_FLAG };
    let description = sentence.replace("{name}", &label);

    if inverted_disable {
        let default = if flag.shipped_present == Some(true) {
            "off"
        } else {
            "on"
        };
        ModOptionGroup {
            generated: true,
            id,
            label,
            section: "Skins".into(),
            description,
            scope,
            requires_option,
            default: default.into(),
            choices: vec![
                choice("on", "On", "", vec![skin_flag(&flag.key, false)]),
                choice("off", "Off", "", vec![skin_flag(&flag.key, true)]),
            ],
        }
    } else {
        let default = if flag.shipped_present == Some(true) {
            "on"
        } else {
            "off"
        };
        ModOptionGroup {
            generated: true,
            id,
            label,
            section: "Skins".into(),
            description,
            scope,
            requires_option,
            default: default.into(),
            choices: vec![
                choice("off", "Off", "", vec![skin_flag(&flag.key, false)]),
                choice("on", "On", "", vec![skin_flag(&flag.key, true)]),
            ],
        }
    }
}

/// One entry of the friendly grouping and labels of skin flags.
enum SkinGroup {
    Faction(FactionGroupSpec<'static>),
    Hero { id: &'static str, label: &'static str, description: &'static str, skins: &'static [(&'static str, &'static str, &'static str)] },
    Toggle { id: &'static str, label: &'static str, description: &'static str, flag_key: &'static str },
    Vehicle { id: &'static str, label: &'static str, description: &'static str, flag_key: &'static str },
}

/// Only flags found in the mod's `user_script_9.lvl` or `side/Skinchanger/*.txt` markers are offered.
static SKIN_GROUPS: &[SkinGroup] = &[
    SkinGroup::Faction(FactionGroupSpec {
        id: "republic-skins",
        label: "Republic skins",
        description: "Choose a Republic clone legion across maps, or keep automatic map matching.",
        auto_disable_flag: "Auto-Legions-REP-Disable",
        skins: &[
            ("no-legion", "No Legion", "NoLegion"),
            ("shinies", "Shinies", "Shinies"),
            ("og-roster", "Original 2005 Legions", "OGRosterRep"),
            ("phase-1", "Phase I Armour", "PhaseI"),
            ("phase-2", "Phase II Armour", "PhaseII"),
            ("332nd", "332nd Legion (Ahsoka)", "Ahsokatroopers"),
            ("shocktroopers", "Shock Troopers (Red)", "Shocktroopers"),
            ("shadow", "Shadow Trooper (Black)", "Shadow"),
            ("187th", "187th Legion (Purple)", "Purple"),
            ("5th-fleet", "5th Fleet (Blue)", "5thfleet"),
            ("7th", "7th Legion (Brown)", "7th"),
            ("41st", "41st Legion (Camo)", "41st"),
            ("41st-white", "41st Elite Corps (White)", "41stWhite"),
            ("91st", "91st Legion (Recon)", "91st"),
            ("104th", "104th Legion (Wolfpack)", "104th"),
            ("212th", "212th Legion (Orange)", "212th"),
            ("327th", "327th Legion (Yellow)", "327th"),
            ("442nd", "442nd Battalion (Green)", "442nd"),
            ("501st", "501st Legion (Blue)", "501st"),
            ("marines", "Galactic Marines", "Marines"),
            ("snow-marines", "Snow Marines", "MarinesSnow"),
            ("senate-troopers", "Senate Troopers", "SenateTroopers"),
            ("senate-guard", "Senate Guard", "SenateCommando"),
        ],
        aliases: &[("Shock", "Shocktroopers")],
    }),
    SkinGroup::Toggle {
        id: "republic-campaign-501st",
        label: "501st only in campaign",
        description: "Use the 501st Legion on campaign missions when Republic skins are set to automatic. A manual choice takes priority.",
        flag_key: "501stOnlyCampaign",
    },
    SkinGroup::Faction(FactionGroupSpec {
        id: "cis-skins",
        label: "CIS skins",
        description: "Choose a Separatist droid appearance across maps, or keep automatic map matching.",
        auto_disable_flag: "Auto-Legions-CIS-Disable",
        skins: &[
            ("unpacked", "Unpacked B1 Droids", "CISUnpackedDroids"),
            ("unmarked", "Unmarked B1 Droids", "CISUnmarkedDroids"),
            ("aquadroids", "Aquadroids", "CISAquadroids"),
            ("comms-packs", "Comms-packs", "CISComsDroids"),
            ("desert", "Desert Camo", "CISDesertDroids"),
            ("geonosis", "Geonosis", "CISGeoDroids"),
            ("grey", "Grey Camo", "CISGreyDroids"),
            ("jungle", "Jungle Camo", "CISJungleDroids"),
            ("backpacks", "Backpacks", "CISPackedDroids"),
            ("snow", "Snow Camo", "CISSnowDroids"),
        ],
        aliases: &[],
    }),
    SkinGroup::Toggle {
        id: "cis-commando-sniper",
        label: "CIS Commando Sniper",
        description: "Give the Separatist sniper a Commando Droid appearance.",
        flag_key: "droidcommandosniper",
    },
    SkinGroup::Faction(FactionGroupSpec {
        id: "empire-skins",
        label: "Empire skins",
        description: "Choose an Imperial trooper appearance across maps, or keep automatic map matching.",
        auto_disable_flag: "Auto-Legions-IMP-Disable",
        skins: &[
            ("camotroopers", "Camotroopers", "ImpCamoTroopers"),
            ("deathtroopers", "Deathtroopers", "ImpDeathtroopers"),
            ("magmatroopers", "Magmatroopers", "ImpMagmatroopers"),
            ("officers", "Imperial Officers", "ImpOfficers"),
            ("phase-3", "Phase III Dark Trooper", "ImpPhase3"),
            ("phase-3-tfu", "Phase III Dark Trooper (TFU)", "ImpPhase3-TFU"),
            ("phase-3-tfu-501st", "Phase III Dark Trooper (TFU 501st)", "ImpPhase3-TFU-501st"),
            ("purgetroopers", "Purgetroopers", "ImpPurgetroopers"),
            ("sandtrooper", "Sandtrooper", "ImpSandtroopers"),
            ("scouts", "Scout Troopers", "ImpScouts"),
            ("shadowtroopers", "Shadow Troopers", "ImpShadowtroopers"),
            ("shocktroopers", "Imperial Shock Trooper", "ImpShocktroopers"),
            ("blue-shocktroopers", "Imperial Shock Trooper (Blue)", "ImpBlueShocktroopers"),
            ("shoretroopers", "Shoretroopers", "ImpShoreTroopers"),
            ("snowtrooper", "Snowtrooper", "ImpSnowTroopers"),
            ("spacetroopers", "Spacetroopers", "ImpSpacetroopers"),
            ("swamptroopers", "Swamptroopers", "ImpSwamptroopers"),
        ],
        aliases: &[],
    }),
    SkinGroup::Toggle {
        id: "empire-og-engineers",
        label: "Original Imperial Engineers",
        description: "Use the classic Imperial Engineer look.",
        flag_key: "ImpengineerOG",
    },
    SkinGroup::Toggle {
        id: "empire-scout-sniper",
        label: "Imperial Scout Sniper",
        description: "Use the Scout Trooper look for the Imperial sniper.",
        flag_key: "ImpSniperScout",
    },
    SkinGroup::Faction(FactionGroupSpec {
        id: "rebels-skins",
        label: "Rebel skins",
        description: "Choose a Rebel Alliance appearance across maps, or keep automatic map matching.",
        auto_disable_flag: "Auto-Legions-ALL-Disable",
        skins: &[
            ("standard", "Standard", "StandardRebels"),
            ("desert", "Desert", "DesertRebels"),
            ("fleet", "Rebel Fleet", "FleetRebels"),
            ("jungle", "Jungle", "JungleRebels"),
            ("kotas-militia", "Kota's Militia", "KotasMilitia"),
            ("snow", "Snow", "SnowRebels"),
            ("urban", "Urban", "UrbanRebels"),
        ],
        aliases: &[],
    }),
    SkinGroup::Hero {
        id: "anakin-skin",
        label: "Anakin Skywalker",
        description: "Choose an alternate visual appearance for Anakin Skywalker.",
        skins: &[
            ("ep2", "Episode II", "Anakin_EPII"),
            ("cloaked", "Cloaked", "Anakin_Cloaked"),
            ("tcw", "Clone Wars", "Anakin_TCW"),
        ],
    },
    SkinGroup::Hero {
        id: "obiwan-skin",
        label: "Obi-Wan Kenobi",
        description: "Choose an alternate visual appearance for Obi-Wan Kenobi.",
        skins: &[
            ("ep1", "Episode I", "Obiwan_EpisodeI"),
            ("ep2", "Episode II", "Obiwan_EpisodeII"),
            ("cloaked", "Cloaked", "Obiwan_Cloaked"),
            ("2003-armor", "2003 Armour", "Obiwan_2003Armor"),
            ("tcw", "Clone Wars", "Obiwan_TCW"),
            ("mando", "Mandalorian Disguise", "Obiwan_MandoDisguise"),
            ("ben-kenobi", "Ben Kenobi", "Obiwan_BenKenobi"),
            ("anakin-ep3", "Episode III Anakin", "Obiwan_AnakinEPIII"),
        ],
    },
    SkinGroup::Hero {
        id: "vader-skin",
        label: "Darth Vader",
        description: "Choose an alternate visual appearance for Darth Vader.",
        skins: &[("damaged", "Battle Damaged", "DamagedVader")],
    },
    SkinGroup::Hero {
        id: "luke-skin",
        label: "Luke Skywalker",
        description: "Choose an alternate visual appearance for Luke Skywalker.",
        skins: &[
            ("pilot", "Pilot", "PilotLuke"),
            ("tatooine", "Tatooine", "TatooineLuke"),
            ("stormtrooper", "Stormtrooper", "StormtrooperLuke"),
            ("yavin-4", "Yavin 4", "Yavin4Luke"),
            ("bespin", "Bespin", "BespinLuke"),
        ],
    },
    SkinGroup::Hero {
        id: "leia-skin",
        label: "Princess Leia",
        description: "Choose an alternate appearance for Princess Leia.",
        skins: &[
            ("hoth", "Hoth", "HothLeia"),
            ("endor", "Endor", "EndorLeia"),
        ],
    },
    SkinGroup::Hero {
        id: "han-skin",
        label: "Han Solo",
        description: "Choose an alternate visual appearance for Han Solo.",
        skins: &[
            ("bespin", "Bespin", "BespinHan"),
            ("stormtrooper", "Stormtrooper", "StormtrooperHan"),
        ],
    },
    SkinGroup::Hero {
        id: "chewbacca-skin",
        label: "Chewbacca",
        description: "Choose an alternate appearance for Chewbacca.",
        skins: &[("bespin", "Bespin", "BespinChewie")],
    },
    SkinGroup::Vehicle {
        id: "rep-interceptor-model",
        label: "Jedi Interceptor",
        description: "Keep the mod's Jedi Interceptor or restore the original 2005 model and landing height.",
        flag_key: "Restore_REP_Interceptor",
    },
    SkinGroup::Vehicle {
        id: "rep-vwing-model",
        label: "V-Wing Bomber",
        description: "Keep the mod's V-Wing Bomber or restore the original 2005 model and landing height.",
        flag_key: "Restore_REP_VWing",
    },
];

/// The entries of [`SKIN_GROUPS`] whose flags are in `discovered`.
fn known_skin_groups(
    requires_option: Option<&(String, String)>,
    discovered: &BTreeMap<String, DiscoveredFlag>,
    consumed: &mut BTreeSet<String>,
) -> Vec<ModOptionGroup> {
    let req = || requires_option.cloned();
    SKIN_GROUPS
        .iter()
        .filter_map(|group| match group {
            SkinGroup::Faction(spec) => build_faction_group(spec, req(), discovered, consumed),
            SkinGroup::Hero { id, label, description, skins } => {
                build_hero_group(id, label, description, req(), skins, discovered, consumed)
            }
            SkinGroup::Toggle { id, label, description, flag_key } => {
                build_known_skin_toggle(id, label, description, flag_key, req(), discovered, consumed)
            }
            SkinGroup::Vehicle { id, label, description, flag_key } => {
                build_vehicle_group(id, label, description, flag_key, req(), discovered, consumed)
            }
        })
        .collect()
}

/// Every group this module can write, for [`built_in_text`].
fn built_in_groups() -> Vec<ModOptionGroup> {
    let files = |names: &[&str]| names.iter().map(|name| (name.to_string(), name.to_string())).collect::<BTreeMap<_, _>>();
    let lvl_pc = files(&["sound/common.bnk", "sound/gal.lvl", "sound/global.lvl", "sound/myg.lvl", "user_script_9.lvl"]);
    let all = files(&["hud_16x09.lvl", "hud_16x10.lvl", "hud_04x03.lvl", crate::mods::prepare::SHADER_PATCH_SETTINGS]);
    let flags = SKIN_GROUPS.iter().flat_map(|group| match group {
        SkinGroup::Faction(FactionGroupSpec { skins, .. }) | SkinGroup::Hero { skins, .. } => skins.iter().map(|skin| skin.2).collect(),
        SkinGroup::Toggle { flag_key, .. } | SkinGroup::Vehicle { flag_key, .. } => vec![*flag_key],
    });
    let discovered = flags
        .map(|key| (key.to_ascii_lowercase(), DiscoveredFlag { key: key.into(), shipped_present: None, script: None }))
        .collect();
    let found = [
        detect_sound_effects(&lvl_pc, true),
        detect_voice_over(&lvl_pc, true),
        detect_hud_layout(&all),
        detect_shader_patch_look(&all),
        detect_user_script_9(&lvl_pc),
    ];
    let mut groups: Vec<_> = found.into_iter().flatten().collect();
    groups.extend(BATTLE_SETTINGS.iter().filter_map(|tag| battle_setting_group(tag, true)));
    groups.extend(known_skin_groups(None, &discovered, &mut BTreeSet::new()));
    groups
}

/// The id every group for a flag without a friendly name starts with.
const UNKNOWN_FLAG: &str = "skin-flag-";

/// Whether `text`, a label, section or description of the group `id`, was written by this program:
/// the same words from a mod's own manifest under another id are its author's.
pub fn built_in_text(id: &str, text: &str) -> bool {
    static TEXTS: OnceLock<HashMap<String, HashSet<String>>> = OnceLock::new();
    if id.starts_with(UNKNOWN_FLAG) {
        return ["Skins", "On", "Off"].contains(&text);
    }
    let texts = TEXTS.get_or_init(|| {
        let texts_of = |group: ModOptionGroup| {
            let choices = group.choices.into_iter().flat_map(|choice| [choice.label, choice.description]);
            let plain = group.description.strip_suffix(SERVER_NOTE).map(str::to_owned);
            (group.id, [group.label, group.section, group.description].into_iter().chain(plain).chain(choices).collect())
        };
        built_in_groups().into_iter().map(texts_of).collect()
    });
    texts.get(id).is_some_and(|texts| texts.contains(text))
}

const LOOK_FLAG: &str = "Toggle the {name} visual skin flag.";
const SERVER_FLAG: &str = "Toggle the {name} skin flag. Server decides online.";

/// The sentence this program wrote as the description of a flag without a friendly name, with
/// `{name}` for the group's label, which is the mod's own name for the flag.
pub fn flag_description(group: &ModOptionGroup) -> Option<&'static str> {
    if !group.generated || !group.id.starts_with(UNKNOWN_FLAG) { return None; }
    let known = |sentence: &&str| group.description == sentence.replace("{name}", &group.label);
    [LOOK_FLAG, SERVER_FLAG].into_iter().find(known)
}

fn detect_skinchanger_options(
    source_dir: &Path,
    lvl_pc_files: &BTreeMap<String, String>,
    has_script9: bool,
) -> Vec<ModOptionGroup> {
    let discovered = discover_skinchanger_flags(source_dir, lvl_pc_files);
    if discovered.is_empty() {
        return Vec::new();
    }

    let req = has_script9.then(|| ("user-script-9".to_string(), "on".to_string()));
    let mut consumed: BTreeSet<String> = BTreeSet::new();
    let mut groups = known_skin_groups(req.as_ref(), &discovered, &mut consumed);

    // Any flag key not listed in the friendly table becomes a plain On/Off entry.
    for (lower, flag) in &discovered {
        if consumed.contains(lower) {
            continue;
        }
        groups.push(build_unknown_flag_group(lower, flag, req.clone()));
    }

    groups
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct OptionsSpec<'a> {
    source_dir: String,
    mod_id: &'a str,
    options: &'a [ModOptionGroup],
}

/// Writes the options spec file passed to `prepare.py --mod` via `BFE_MOD_OPTIONS`.
pub(crate) fn write_options_spec(
    path: &Path,
    source_dir: &Path,
    mod_id: &str,
    groups: &[ModOptionGroup],
) -> Result<(), String> {
    let spec = OptionsSpec {
        source_dir: source_dir.to_string_lossy().into_owned(),
        mod_id,
        options: groups,
    };
    let bytes = serde_json::to_vec_pretty(&spec)
        .map_err(|e| format!("Failed encoding mod options spec: {e}"))?;
    fs::write(path, bytes).map_err(|e| format!("Failed writing {}: {e}", path.display()))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreparedChoiceDelta {
    #[serde(default)]
    prepared_overlay: Option<String>,
    #[serde(default)]
    omit_prepared: Vec<String>,
    #[serde(default)]
    restore_stock_banks: Vec<String>,
    #[serde(default)]
    conditional_overlays: Vec<ModConditionalOverlay>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OptionsReceipt {
    #[serde(default)]
    choices: BTreeMap<String, BTreeMap<String, PreparedChoiceDelta>>,
    /// Groups whose every choice changes nothing the game shows (tools/zero_mod_skins.py).
    #[serde(default)]
    hidden: Vec<String>,
    /// Choices that change nothing the game shows, by group.
    #[serde(default)]
    hidden_choices: BTreeMap<String, Vec<String>>,
}

/// Merges prepared overlay deltas from `.prepare-mod-options.json` into `groups`, leaving out
/// the groups and choices it lists as changing nothing (never a group's default choice).
pub(crate) fn apply_prepared_options(
    groups: &mut Vec<ModOptionGroup>,
    output_dir: &Path,
) -> Result<(), String> {
    let path = output_dir.join(OPTIONS_RECEIPT);
    if !path.is_file() {
        return Ok(());
    }
    let bytes = bfe_content::files::read_file(&path, MAX_OPTIONS_BYTES)
        .map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    let receipt: OptionsReceipt = serde_json::from_slice(&bytes)
        .map_err(|e| format!("The mod options preparation record is damaged: {e}"))?;
    groups.retain_mut(|group| {
        if receipt.hidden.contains(&group.id) {
            return false;
        }
        let Some(hidden) = receipt.hidden_choices.get(&group.id) else {
            return true;
        };
        let default = group.default.clone();
        group.choices.retain(|choice| choice.id == default || !hidden.contains(&choice.id));
        group.choices.len() > 1
    });
    for group in groups {
        let Some(by_choice) = receipt.choices.get(&group.id) else {
            continue;
        };
        for choice in &mut group.choices {
            let Some(delta) = by_choice.get(&choice.id) else {
                continue;
            };
            choice.prepared_overlay = delta.prepared_overlay.clone();
            choice.omit_prepared = delta.omit_prepared.clone();
            choice.restore_stock_banks = delta.restore_stock_banks.clone();
            choice.conditional_overlays = delta.conditional_overlays.clone();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_words_of_this_program_count_as_its_own() {
        for group in built_in_groups() {
            let choices = group.choices.iter().flat_map(|choice| [&choice.label, &choice.description]);
            for text in [&group.label, &group.section, &group.description].into_iter().chain(choices) {
                assert!(built_in_text(&group.id, text), "{}: {text}", group.id);
            }
        }
        assert_eq!(SKIN_GROUPS.len() + BATTLE_SETTINGS.len() + 5, built_in_groups().len());
        // A group is saved with the server's note or without it.
        assert!(built_in_text("anakin-skin", "Choose an alternate visual appearance for Anakin Skywalker."));
        assert!(!built_in_text("battles", "SPACE"));
        assert!(!built_in_text("battles", "Sound effects"));
        assert!(!built_in_text("sound-effects", "Archive is truncated."));

        let flag = DiscoveredFlag { key: "NewHero".into(), shipped_present: None, script: None };
        let mut group = build_unknown_flag_group("newhero", &flag, None);
        assert_eq!(flag_description(&group), Some(SERVER_FLAG));
        assert!(built_in_text(&group.id, "On") && !built_in_text(&group.id, &group.label));
        group.id = "battles".into();
        assert_eq!(flag_description(&group), None);
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bfe-mods-opt-{tag}-{}-{}",
            std::process::id(),
            crate::archive::random_hex_suffix()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn idle_backup_filter_recognizes_audio_and_disabled_script_backups() {
        assert!(is_idle_option_backup("sound/common_og.bnk"));
        assert!(is_idle_option_backup("sound/common_alt.bnk"));
        assert!(is_idle_option_backup("sound/global_ogvo.lvl"));
        assert!(is_idle_option_backup("sound/myg_remvo.lvl"));
        assert!(is_idle_option_backup("user_script_9-disable.lvl"));
        assert!(!is_idle_option_backup("sound/common.bnk"));
        assert!(!is_idle_option_backup("sound/global.lvl"));
        assert!(!is_idle_option_backup("sound/myg.lvl"));
        assert!(!is_idle_option_backup("user_script_9.lvl"));
        assert!(!is_idle_option_backup("side/rep.lvl"));
    }

    #[test]
    fn a_disabled_script_backup_cannot_activate_skin_choices() {
        let dir = temp_dir("disabled-script");
        let data = dir.join("data/_lvl_pc");
        fs::create_dir_all(data.join("side/Skinchanger")).unwrap();
        fs::write(data.join("side/Skinchanger/501st.txt"), b"").unwrap();
        fs::write(data.join("user_script_9-Disable.lvl"), b"disabled").unwrap();
        assert!(detect_mod_options(&dir, GameFamily::Swbf2).unwrap().is_empty());
        fs::rename(data.join("user_script_9-Disable.lvl"), data.join("user_script_9.lvl")).unwrap();
        assert!(!detect_mod_options(&dir, GameFamily::Swbf2).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_audio_hud_script_and_skin_options_with_installer_defaults() {
        use crate::mods::script_options::test_util::*;
        use bfe_script::opcode::OpCode;

        let dir = temp_dir("detect-all");
        for rel in [
            "data/_lvl_pc/sound/common.bnk",
            "data/_lvl_pc/sound/common_og.bnk",
            "data/_lvl_pc/sound/gal.lvl",
            "data/_lvl_pc/sound/gal_ogvo.lvl",
            "data/_lvl_pc/sound/global.lvl",
            "data/_lvl_pc/sound/global_ogvo.lvl",
            "data/_lvl_pc/sound/myg.lvl",
            "data/_lvl_pc/sound/myg_ogvo.lvl",
            "addon/CustomUi/HUD/hud_16x09.lvl",
            "addon/CustomUi/HUD/hud_16x10.lvl",
            "addon/CustomUi/HUD/hud_04x03.lvl",
            "data/_lvl_pc/side/Skinchanger/CW.lvl",
            "data/_lvl_pc/side/Skinchanger/update.txt",
        ] {
            let p = dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"synthetic").unwrap();
        }
        let mut root = ProtoSpec::new(0, 16);
        emit_flag_branch(&mut root, "Auto-Legions-REP-Disable", 0.0, |p| {
            emit_set_class_prop(p, "rep_inf_rifleman", "GeometryName", "rep_auto");
        });
        emit_flag_branch(&mut root, "501st", 1.0, |p| {
            emit_set_class_prop(p, "rep_inf_rifleman", "GeometryName", "rep_501");
        });
        emit_flag_branch(&mut root, "212th", 1.0, |p| {
            emit_set_class_prop(p, "rep_inf_rifleman", "OverrideTexture", "tex_212");
        });
        emit_flag_branch(&mut root, "HothLeia", 1.0, |p| {
            emit_set_class_prop(p, "all_hero_leia", "GeometryName", "leia_hoth");
            emit_set_class_prop(p, "all_hero_leia", "CollisionRootScale", "0.95");
        });
        emit_flag_branch(&mut root, "Restore_REP_VWing", 1.0, |p| {
            emit_set_class_prop(p, "rep_fly_vwing", "GeometryName", "vwing_og");
            emit_set_class_prop(p, "rep_fly_vwing", "LandedHeight", "0.5");
        });
        root.code.push(ins_abc(OpCode::Return, 0, 1, 0));
        let script_lvl = encode_script_lvl(&[("user_script_9", &root)]);
        fs::write(dir.join("data/_lvl_pc/user_script_9.lvl"), script_lvl).unwrap();

        let groups = detect_mod_options(&dir, GameFamily::Swbf2).unwrap();
        let ids: Vec<&str> = groups.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "sound-effects",
                "clone-voice-over",
                "hud-layout",
                "user-script-9",
                "republic-skins",
                "leia-skin",
                "rep-vwing-model",
            ]
        );
        assert_eq!(groups[0].default, "mod-pack");
        assert_eq!(groups[0].scope, ModOptionScope::PlayerChoice);
        assert_eq!(groups[1].default, "mod-pack");
        assert_eq!(groups[2].default, "16x9");
        assert_eq!(groups[2].choices.len(), 5);
        assert!(groups[2].choices.iter().any(|c| c.id == "auto"));
        assert_eq!(groups[3].default, "on");
        assert_eq!(groups[3].scope, ModOptionScope::ServerChoice);
        assert_eq!(
            groups[4].requires_option,
            Some(("user-script-9".into(), "on".into()))
        );
        assert_eq!(groups[4].default, "auto");
        assert_eq!(groups[4].scope, ModOptionScope::PlayerChoice);
        let rep_choices: Vec<&str> = groups[4].choices.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(rep_choices, ["auto", "212th", "501st"]);
        assert_eq!(groups[5].scope, ModOptionScope::ServerChoice);
        assert_eq!(groups[6].scope, ModOptionScope::ServerChoice);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_audio_via_configurator_stock_fallback_and_battle_settings_from_load_save() {
        use crate::mods::script_options::test_util::build_load_save_lvl;

        let dir = temp_dir("detect-nov-layout");
        for rel in [
            "BF2RConfigurator/update.txt",
            "data/_lvl_pc/sound/common.bnk",
            "data/_lvl_pc/sound/gal.lvl",
            "data/_lvl_pc/sound/global.lvl",
            "data/_lvl_pc/sound/myg.lvl",
        ] {
            let p = dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"synthetic").unwrap();
        }
        let iface = dir.join("addon/CustomUi/scripts/interface_controller.lvl");
        fs::create_dir_all(iface.parent().unwrap()).unwrap();
        fs::write(
            &iface,
            build_load_save_lvl(&[
                ("aihero", 2.0),
                ("heroVO", 2.0),
                ("customColor", 2.0),
                ("unknownBattleFlag", 2.0),
                ("awardEffects", 1.0),
                ("awardWeapons", 2.0),
                ("saveSpOptions", 1.0),
            ]),
        )
        .unwrap();

        let groups = detect_mod_options(&dir, GameFamily::Swbf2).unwrap();
        let sfx = groups.iter().find(|g| g.id == "sound-effects").unwrap();
        assert_eq!(sfx.default, "mod-pack");
        assert_eq!(sfx.choices[1].files[0].action, ModFileAction::UseStock);
        let vo = groups.iter().find(|g| g.id == "clone-voice-over").unwrap();
        assert_eq!(vo.default, "mod-pack");
        assert_eq!(vo.choices[1].files.len(), 3);
        assert!(vo.choices[1].files.iter().all(|f| f.action == ModFileAction::UseStock));
        let battle: Vec<(&str, &str, ModOptionScope)> = groups
            .iter()
            .filter(|g| g.section == "Battle")
            .map(|g| (g.id.as_str(), g.default.as_str(), g.scope))
            .collect();
        assert_eq!(groups.iter().find(|g| g.id == "custom-map-color").unwrap().label, "Custom map list colours");
        assert_eq!(
            battle,
            [
                ("ai-heroes", "on", ModOptionScope::ServerChoice),
                ("hero-voice-over", "on", ModOptionScope::PlayerChoice),
                ("custom-map-color", "on", ModOptionScope::PlayerChoice),
                ("award-effects", "off", ModOptionScope::PlayerChoice),
                ("award-weapons", "on", ModOptionScope::ServerChoice),
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manual_sound_pack_without_configurator_can_restore_voices_and_effects() {
        let dir = temp_dir("manual-sound-pack");
        fs::create_dir_all(dir.join("sound")).unwrap();
        for name in ["common.bnk", "gal.lvl", "global.lvl", "hot.lvl", "myg.lvl", "pol.lvl", "tat.lvl"] {
            fs::write(dir.join("sound").join(name), b"fixture").unwrap();
        }
        let groups = detect_mod_options(&dir, GameFamily::Swbf2).unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].id, "sound-effects");
        assert_eq!(groups[1].id, "clone-voice-over");
        assert_eq!(groups[1].label, "Battle voice-over");
        assert!(groups[1].choices[1].files.iter().all(|f| f.action == ModFileAction::UseStock));
        assert!(detect_mod_options(&dir, GameFamily::Swbf1).unwrap().is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn no_revert_options_for_2004_sound_mod_or_2005_total_conversion_without_backups() {
        // Invented 2004 sound mod: no 2005-only options even if sound/HUD/Shader Patch paths exist.
        let swbf1_dir = temp_dir("swbf1-sound-mod");
        for rel in [
            "Data/_LVL_PC/Sound/common.bnk",
            "Data/_LVL_PC/Sound/common_og.bnk",
            "Data/_LVL_PC/Sound/global.lvl",
            "Data/_LVL_PC/Sound/global_ogvo.lvl",
            "addon/UI/HUD/hud_16x09.lvl",
            "addon/UI/HUD/hud_16x10.lvl",
            "shader patch.yml",
        ] {
            let p = swbf1_dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"synthetic").unwrap();
        }
        assert!(detect_mod_options(&swbf1_dir, GameFamily::Swbf1).unwrap().is_empty());

        // An explicit bfe-mod-options.json manifest (even wrapped in a mod folder) still works on 2004.
        let manifest_path = swbf1_dir.join("MyPack/bfe-mod-options.json");
        fs::create_dir_all(manifest_path.parent().unwrap()).unwrap();
        fs::write(
            &manifest_path,
            br#"[{"id":"custom-audio","label":"Custom audio","section":"Audio","description":"Explicit manifest option.","scope":"player-choice","default":"mod","choices":[{"id":"mod","label":"Mod","description":"","files":[]},{"id":"orig","label":"Original","description":"","files":[]}]}]"#,
        )
        .unwrap();
        let swbf1_manifest = detect_mod_options(&swbf1_dir, GameFamily::Swbf1).unwrap();
        assert_eq!(swbf1_manifest.len(), 1);
        assert_eq!(swbf1_manifest[0].id, "custom-audio");
        let _ = fs::remove_dir_all(&swbf1_dir);

        // Invented 2005 total conversion replacing common.bnk, global/gal/myg.lvl, sides, and ingame.lvl
        // without shipping backup pairs or a manifest: zero revert toggles are invented.
        let tc_dir = temp_dir("swbf2-total-conversion");
        for rel in [
            "data/_lvl_pc/sound/common.bnk",
            "data/_lvl_pc/sound/gal.lvl",
            "data/_lvl_pc/sound/global.lvl",
            "data/_lvl_pc/sound/myg.lvl",
            "data/_lvl_pc/ingame.lvl",
            "data/_lvl_pc/side/rep.lvl",
        ] {
            let p = tc_dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"synthetic").unwrap();
        }
        assert!(detect_mod_options(&tc_dir, GameFamily::Swbf2).unwrap().is_empty());
        let _ = fs::remove_dir_all(&tc_dir);
    }

    #[test]
    fn invented_release_adds_unknown_flags_hides_removed_keys_and_honors_changed_defaults() {
        use crate::mods::script_options::test_util::*;
        use bfe_content::mods::{ModRecord, ModKind};
        use bfe_script::opcode::OpCode;

        let dir = temp_dir("invented-release");
        // Build user_script_9.lvl with:
        // - Republic 501st & 212th (501st shipped as active .txt -> changed default!)
        // - Luke Tatooine only (PilotLuke removed!)
        // - No DamagedVader (entire vader-skin group removed!)
        // - NewLookHero (unknown extra hero flag, look-only -> PlayerChoice)
        // - NewScaledHero (unknown extra hero flag, CollisionRootScale -> ServerChoice)
        let mut root = ProtoSpec::new(0, 16);
        emit_flag_branch(&mut root, "Auto-Legions-REP-Disable", 0.0, |p| {
            emit_set_class_prop(p, "rep_inf_rifleman", "GeometryName", "rep_auto");
        });
        emit_flag_branch(&mut root, "501st", 1.0, |p| {
            emit_set_class_prop(p, "rep_inf_rifleman", "GeometryName", "rep_501");
        });
        emit_flag_branch(&mut root, "212th", 1.0, |p| {
            emit_set_class_prop(p, "rep_inf_rifleman", "GeometryName", "rep_212");
        });
        emit_flag_branch(&mut root, "TatooineLuke", 1.0, |p| {
            emit_set_class_prop(p, "all_hero_luke_jedi", "GeometryName", "luke_tat");
        });
        emit_flag_branch(&mut root, "NewLookHero", 1.0, |p| {
            emit_set_class_prop(p, "rep_hero_new", "GeometryName", "new_hero_mdl");
            emit_set_class_prop(p, "rep_hero_new", "OverrideTexture", "new_hero_tex");
        });
        emit_flag_branch(&mut root, "NewScaledHero", 1.0, |p| {
            emit_set_class_prop(p, "rep_hero_tall", "GeometryName", "tall_hero_mdl");
            emit_set_class_prop(p, "rep_hero_tall", "CollisionRootScale", "1.15");
        });
        root.code.push(ins_abc(OpCode::Return, 0, 1, 0));

        let script_path = dir.join("data/_lvl_pc/user_script_9.lvl");
        fs::create_dir_all(script_path.parent().unwrap()).unwrap();
        fs::write(&script_path, encode_script_lvl(&[("user_script_9", &root)])).unwrap();

        // Shipped marker files set defaults: 501st active, plus two unknown marker-only flags.
        let skin_dir = dir.join("data/_lvl_pc/side/Skinchanger");
        fs::create_dir_all(&skin_dir).unwrap();
        fs::write(skin_dir.join("501st.txt"), b"").unwrap();
        fs::write(skin_dir.join("OpaqueMarker.txt"), b"").unwrap();
        fs::write(skin_dir.join("DormantFlag-Disable.txt"), b"").unwrap();

        // load_save flips defaults (aihero off, awardEffects on) and drops customColor.
        let iface = dir.join("addon/CustomUi/scripts/interface_controller.lvl");
        fs::create_dir_all(iface.parent().unwrap()).unwrap();
        fs::write(
            &iface,
            build_load_save_lvl(&[("aihero", 1.0), ("awardEffects", 2.0)]),
        )
        .unwrap();

        let groups = detect_mod_options(&dir, GameFamily::Swbf2).unwrap();
        let by_id: BTreeMap<&str, &ModOptionGroup> =
            groups.iter().map(|g| (g.id.as_str(), g)).collect();

        // Changed defaults from load_save and removed battle option.
        assert_eq!(by_id["ai-heroes"].default, "off");
        assert_eq!(by_id["award-effects"].default, "on");
        assert_eq!(by_id["award-effects"].scope, ModOptionScope::PlayerChoice);
        assert!(!by_id.contains_key("custom-map-color"));

        // Changed default from shipped 501st.txt; removed Vader group and removed PilotLuke choice.
        assert_eq!(by_id["republic-skins"].default, "501st");
        assert!(!by_id.contains_key("vader-skin"));
        let luke_choices: Vec<&str> = by_id["luke-skin"]
            .choices
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(luke_choices, ["default", "tatooine"]);

        // Extra unknown flags: look-only -> PlayerChoice; scaled or marker-only -> ServerChoice.
        let look_extra = by_id["skin-flag-newlookhero"];
        assert_eq!(look_extra.label, "New Look Hero");
        assert_eq!(look_extra.scope, ModOptionScope::PlayerChoice);
        assert_eq!(look_extra.default, "off");

        let scaled_extra = by_id["skin-flag-newscaledhero"];
        assert_eq!(scaled_extra.label, "New Scaled Hero");
        assert_eq!(scaled_extra.scope, ModOptionScope::ServerChoice);
        assert_eq!(scaled_extra.default, "off");

        let opaque_marker = by_id["skin-flag-opaquemarker"];
        assert_eq!(opaque_marker.label, "Opaque Marker");
        assert_eq!(opaque_marker.scope, ModOptionScope::ServerChoice);
        assert_eq!(opaque_marker.default, "on");

        let dormant_marker = by_id["skin-flag-dormantflag"];
        assert_eq!(dormant_marker.label, "Dormant Flag");
        assert_eq!(dormant_marker.scope, ModOptionScope::ServerChoice);
        assert_eq!(dormant_marker.default, "off");

        // Saved choices for removed groups/choices are ignored quietly without errors.
        let record = ModRecord {
            schema: bfe_content::mods::MOD_RECORD_SCHEMA,
            id: "invented-release".into(),
            name: "Invented Release".into(),
            version: "2.0".into(),
            authors: Vec::new(),
            game: GameFamily::Swbf2,
            kinds: vec![ModKind::Side],
            source_url: None,
            page_url: None,
            archive_sha256: None,
            archive_bytes: 0.0,
            prepared_bytes: 0.0,
            prepared_stale: false,
            kept_prepared: None,
            licence: None,
            description: String::new(),
            installed_at: None,
            addon_dirs: Vec::new(),
            data_roots: Vec::new(),
            missions: Vec::new(),
            replaces: Vec::new(),
            requires: Vec::new(),
            provides: Vec::new(),
            local_picture: None,
            prepared_generation: None,
            prepared_hash: None,
            content_sha256: None,
            options: groups,
            problems: Vec::new(),
            parts: Vec::new(),
            package_parts: Vec::new(),
            package_version: None,
        };
        let mut stale_saved = BTreeMap::new();
        stale_saved.insert("vader-skin".into(), "damaged".into());
        stale_saved.insert("custom-map-color".into(), "off".into());
        stale_saved.insert("luke-skin".into(), "pilot".into());
        stale_saved.insert("skin-flag-newlookhero".into(), "on".into());
        stale_saved.insert("skin-flag-newscaledhero".into(), "on".into());

        let offline = record.resolve_options(Some(&stale_saved), true);
        assert!(!offline.contains_key("vader-skin"));
        assert!(!offline.contains_key("custom-map-color"));
        assert_eq!(offline.get("luke-skin").map(String::as_str), Some("default"));
        assert_eq!(offline.get("republic-skins").map(String::as_str), Some("501st"));
        assert_eq!(offline.get("skin-flag-newlookhero").map(String::as_str), Some("on"));
        assert_eq!(offline.get("skin-flag-newscaledhero").map(String::as_str), Some("on"));

        // Online locks ServerChoice unknown flags while keeping look-only extra flag!
        let online = record.resolve_options(Some(&stale_saved), false);
        assert_eq!(online.get("skin-flag-newlookhero").map(String::as_str), Some("on"));
        assert_eq!(online.get("skin-flag-newscaledhero").map(String::as_str), Some("off"));
        assert_eq!(online.get("skin-flag-opaquemarker").map(String::as_str), Some("on"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_shader_patch_look_from_preset_or_config_files() {
        let dir = temp_dir("detect-shader-patch");
        let p = dir.join("shader patch.yml");
        fs::write(&p, b"Enable User Effects Config: yes\n").unwrap();
        let groups = detect_mod_options(&dir, GameFamily::Swbf2).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].id, "shader-patch-look");
        assert_eq!(groups[0].label, "Shader Patch look");
        assert_eq!(groups[0].section, "Visuals");
        assert_eq!(groups[0].default, "on");
        assert_eq!(groups[0].scope, ModOptionScope::PlayerChoice);
        let choice_ids: Vec<&str> = groups[0].choices.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(choice_ids, ["on", "off"]);
        // Off leaves the prepared look out; on keeps it.
        assert!(groups[0].choices[0].omit_prepared.is_empty());
        assert_eq!(groups[0].choices[1].omit_prepared, [SHADER_PATCH_LOOK_FILE]);
        let _ = fs::remove_dir_all(&dir);

        // The patch's own data alone has no look to switch (preparation reads the settings or a preset).
        let data_dir = temp_dir("detect-shader-patch-data");
        let data = data_dir.join("WrappedPack/data/shaderpatch/materials.mcfg");
        fs::create_dir_all(data.parent().unwrap()).unwrap();
        fs::write(&data, b"\0").unwrap();
        assert!(detect_mod_options(&data_dir, GameFamily::Swbf2).unwrap().is_empty());
        let _ = fs::remove_dir_all(&data_dir);

        // Wrapped inside a mod's own subfolder (not only at the top of source/).
        for (tag, rel) in [
            ("wrapped-yml", "WrappedPack/GameData/shader patch.yml"),
            ("wrapped-spfx", "WrappedPack/Presets/custom_preset.spfx"),
            ("nested-spfx", "data/shaderpatch/custom_preset.spfx"),
        ] {
            let sub = temp_dir(tag);
            let target = sub.join(rel);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(&target, b"Bloom: true\n").unwrap();
            let groups = detect_mod_options(&sub, GameFamily::Swbf2).unwrap();
            assert_eq!(groups.len(), 1, "{rel}");
            assert_eq!(groups[0].id, "shader-patch-look", "{rel}");
            // 2004 mods never receive the 2005-only Shader Patch option.
            assert!(detect_mod_options(&sub, GameFamily::Swbf1).unwrap().is_empty(), "{rel}");
            let _ = fs::remove_dir_all(&sub);
        }
    }

    #[test]
    fn applies_prepared_option_deltas_from_receipt() {
        let dir = temp_dir("receipt");
        let mut groups = vec![ModOptionGroup {
            generated: true,
            id: "hud-layout".into(),
            label: "HUD layout".into(),
            section: "Interface".into(),
            description: String::new(),
            scope: ModOptionScope::PlayerChoice,
            requires_option: None,
            default: "16x9".into(),
            choices: vec![
                choice("16x9", "16:9", "", Vec::new()),
                choice("4x3", "4:3", "", Vec::new()),
            ],
        }];
        let receipt = serde_json::json!({
            "choices": {
                "hud-layout": {
                    "4x3": {
                        "preparedOverlay": ".options/hud-layout/4x3",
                        "omitPrepared": ["common/hud/1playerhud.json"]
                    }
                }
            }
        });
        fs::write(dir.join(OPTIONS_RECEIPT), serde_json::to_vec(&receipt).unwrap()).unwrap();
        apply_prepared_options(&mut groups, &dir).unwrap();
        assert_eq!(
            groups[0].choices[1].prepared_overlay.as_deref(),
            Some(".options/hud-layout/4x3")
        );
        assert_eq!(
            groups[0].choices[1].omit_prepared,
            vec!["common/hud/1playerhud.json".to_string()]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
