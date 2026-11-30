//! What a mod is, worked out from its files: an archive or folder in, a
//! [`ModInspection`] out, with nothing written to disk.
//!
//! The layouts the two games load (docs/mods-internals.md):
//! - an add-on map: a folder holding `addme.script` and, beside it, a
//!   `data/_lvl_pc` tree (`Data/_LVL_PC` in the 2004 game) with the map's
//!   `mission.lvl`, world and own sides, at any depth of the archive;
//! - a replacement: files laid out like the game's own `data/_lvl_pc`
//!   (`side/`, `fpm/`, `sound/`, `movies/`, `load/`, `shell/`, a map folder,
//!   or a loose shared archive such as `common.lvl`), at any depth.
//!
//! Which game a mod is for comes first from its compiled scripts (the 2004
//! game's are Lua 4.0, the 2005 game's Lua 5.0), then from file names only one
//! game uses, then from the archive's own name. Mods are data: an injected
//! library or a replacement of the game's program is refused, any other
//! program is left out and never installed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bfe_content::mods::{classify_impact, slugify_mod_id, ModKind, ModReplacement};
use bfe_family::GameFamily;

use crate::mods::archive_io::{
    list_source_files, read_probe_files, SourceFileEntry, SourceListing, MAX_PROBE_BYTES,
};
use crate::mods::{ModInspection, SourceFormat};

/// Header of a compiled Lua 4.0 chunk (the 2004 game's scripts).
const LUA40_MAGIC: &[u8] = b"\x1bLua\x40";

/// Header of a compiled Lua 5.0 chunk (the 2005 game's scripts).
const LUA50_MAGIC: &[u8] = b"\x1bLua\x50";

/// Programs, scripts for a command shell and installers: never installed.
const PROGRAM_EXTENSIONS: &[&str] = &[
    "exe", "dll", "so", "dylib", "asi", "msi", "bat", "cmd", "sh", "ps1", "vbs", "com", "scr",
    "jar", "appimage", "reg", "lnk",
];

/// Libraries that only work loaded into the game's own program.
const INJECTED_EXTENSIONS: &[&str] = &["dll", "asi", "so", "dylib"];

/// The games' own programs: a mod replacing one needs a patched game.
const GAME_PROGRAMS: &[&str] = &["battlefront.exe", "battlefrontii.exe"];

/// Documentation, pictures, munge requests and system leftovers: kept in the
/// mod's folder as its author published them, never read as game files.
const DOCUMENT_EXTENSIONS: &[&str] = &[
    "txt", "md", "rtf", "pdf", "doc", "docx", "odt", "htm", "html", "url", "nfo", "jpg", "jpeg",
    "png", "gif", "webp", "bmp", "ico", "tga", "ini", "req", "log", "xml", "json", "lua", "odf",
    "msh", "zip", "7z", "rar",
];

/// Archive formats a player may have put inside a mod's archive.
const NESTED_ARCHIVES: &[&str] = &["zip", "7z", "rar"];

/// Folder names below a `_lvl_pc` root that the games read replacements from.
const REPLACEMENT_TREES: &[&str] = &["side", "fpm", "sound", "movies", "load", "shell", "common"];

/// Stock army archive stems (lowercase) recognised when shipped loose outside a `side/` folder.
const STOCK_SIDE_STEMS: &[&str] = &[
    "all", "cis", "des", "ewk", "gam", "gar", "geo", "gun", "imp", "jed", "rep", "snw", "tur",
    "wok",
];

/// Stock map archive stems (lowercase) recognised when shipped loose outside `<planet>/`.
const STOCK_MAP_STEMS: &[&str] = &[
    "bes1", "bes2", "cor1", "dag1", "dea1", "end1", "fel1", "geo1", "hot1", "kam1", "kas1",
    "kas2", "mus1", "myg1", "nab1", "nab2", "pol1", "rhn1", "rhn2", "spa1", "spa2", "spa3",
    "spa4", "spa6", "spa7", "spa8", "spa9", "tan1", "tat1", "tat2", "tat3", "uta1", "yav1",
    "yav2",
];

/// Stock sound archive stems (lowercase) recognised when shipped loose outside `sound/`.
const STOCK_SOUND_STEMS: &[&str] = &["cw", "gcw", "global"];

fn extension(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, ext)| ext)
}

fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn parent_dir(rel: &str) -> &str {
    rel.rfind('/').map_or("", |idx| &rel[..idx])
}

/// Whether a path is documentation or a system leftover (lowercase input).
fn is_document(lower: &str) -> bool {
    if lower.split('/').any(|segment| segment == "__macosx") {
        return true;
    }
    let name = file_name(lower);
    if matches!(name, ".ds_store" | "thumbs.db" | "desktop.ini" | "readme" | "license" | "licence")
        || name.starts_with("._")
    {
        return true;
    }
    DOCUMENT_EXTENSIONS.contains(&extension(name))
}

/// Refuses a mod that needs the game's program changed or a library loaded into
/// it, and returns the other program files, which are left out of the install.
fn program_files(files: &[SourceFileEntry]) -> Result<Vec<String>, String> {
    let mut left_out = Vec::new();
    for entry in files {
        let lower = entry.rel_path.to_ascii_lowercase();
        let name = file_name(&lower);
        let ext = extension(name);
        if !PROGRAM_EXTENSIONS.contains(&ext) {
            continue;
        }
        if GAME_PROGRAMS.contains(&name) {
            return Err(format!(
                "This mod replaces the game's own program ({}). Battlefront Eternal plays the game's \
                 files with its own engine and cannot use a changed game program.",
                file_name(&entry.rel_path)
            ));
        }
        if INJECTED_EXTENSIONS.contains(&ext) {
            return Err(format!(
                "This mod works by loading a library into the game's own program ({}). Battlefront \
                 Eternal never loads libraries from mods.",
                file_name(&entry.rel_path)
            ));
        }
        left_out.push(entry.rel_path.clone());
    }
    Ok(left_out)
}

/// The game a compiled script was made for, from the Lua header it carries.
fn lua_family(bytes: &[u8]) -> Option<GameFamily> {
    let has50 = bytes.windows(LUA50_MAGIC.len()).any(|w| w == LUA50_MAGIC);
    let has40 = bytes.windows(LUA40_MAGIC.len()).any(|w| w == LUA40_MAGIC);
    match (has40, has50) {
        (false, true) => Some(GameFamily::Swbf2),
        (true, false) => Some(GameFamily::Swbf1),
        _ => None,
    }
}

/// File names only the 2005 game's `data/_lvl_pc` holds (lowercase, relative to a root).
fn swbf2_only(rel_under_root: &str) -> bool {
    matches!(rel_under_root, "ingame.lvl" | "inshell.lvl" | "global.lvl")
        || rel_under_root.starts_with("fpm/")
        || rel_under_root == "sound/global.lvl"
}

/// File names only the 2004 game's `Data/_LVL_PC` holds: its language folders.
fn swbf1_only(rel_under_root: &str) -> bool {
    ["common/", "shell/"].iter().any(|top| {
        rel_under_root.strip_prefix(top).is_some_and(|rest| {
            rest.split('/').next().is_some_and(|lang| {
                matches!(lang, "eng" | "fre" | "ger" | "ita" | "spa" | "uk")
            })
        })
    }) || rel_under_root == "load/load.lvl"
}

/// What a file below a `_lvl_pc` root replaces, from its place in the tree
/// (`rel` lowercase, relative to the root). None for files the games do not read.
fn classify_replacement(rel: &str) -> Option<ModReplacement> {
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() || is_document(rel) {
        return None;
    }
    let ext = extension(file_name(rel));
    if !matches!(ext, "lvl" | "mvs" | "bnk") {
        return None;
    }
    let top = rel.split('/').next().unwrap_or("");
    let (kind, target) = match top {
        "side" | "fpm" => (ModKind::Side, rel.to_string()),
        "sound" => (ModKind::Sound, rel.to_string()),
        "movies" | "load" | "shell" => (ModKind::Interface, rel.to_string()),
        "common" if rel.contains("shell") || rel.contains("load") => (ModKind::Interface, rel.to_string()),
        "common" => (ModKind::Other, rel.to_string()),
        _ => match rel {
            "shell.lvl" | "inshell.lvl" | "core.lvl" => (ModKind::Interface, rel.to_string()),
            "common.lvl" | "ingame.lvl" | "mission.lvl" => (ModKind::Other, rel.to_string()),
            _ if rel.contains('/') && ext == "lvl" => (ModKind::Map, rel.to_string()),
            _ if !rel.contains('/') && ext == "lvl" => {
                let stem = rel.strip_suffix(".lvl").unwrap_or(rel);
                if STOCK_SIDE_STEMS.contains(&stem) {
                    (ModKind::Side, format!("side/{rel}"))
                } else if STOCK_MAP_STEMS.contains(&stem) && stem.len() >= 3 {
                    (ModKind::Map, format!("{}/{rel}", &stem[..3]))
                } else if STOCK_SOUND_STEMS.contains(&stem) {
                    (ModKind::Sound, format!("sound/{rel}"))
                } else {
                    (ModKind::Other, rel.to_string())
                }
            }
            _ if ext == "mvs" => (
                ModKind::Interface,
                if rel.contains('/') { rel.to_string() } else { format!("movies/{rel}") },
            ),
            _ if ext == "bnk" => (
                ModKind::Sound,
                if rel.contains('/') { rel.to_string() } else { format!("sound/{rel}") },
            ),
            _ => (ModKind::Other, rel.to_string()),
        },
    };
    Some(ModReplacement { kind, target })
}

/// Whether `replaces` contains at least one replacement target that takes effect
/// when prepared for `family` (menu-only `shell.lvl` files in 2005 are excluded).
pub fn has_preparable_replacements(replaces: &[ModReplacement], family: GameFamily) -> bool {
    replaces.iter().any(|rep| {
        let t = rep.target.as_str();
        match family {
            GameFamily::Swbf2 => {
                !matches!(t, "shell.lvl" | "inshell.lvl" | "custom_gc_10.lvl" | "user_script_10.lvl")
                    && !t.starts_with("movies/")
            }
            GameFamily::Swbf1 => t != "inshell.lvl",
        }
    })
}

/// Maps each normalized replacement target (e.g. `"side/cis.lvl"`, `"tat/tat2.lvl"`,
/// `"ingame.lvl"`) to its extracted file under `source_dir`, skipping files inside
/// `addon_dirs`, program files and documents. Files under `_lvl_pc` take precedence
/// over loose copies with the same normalized target.
pub fn resolve_replacement_sources(
    source_dir: &Path,
    addon_dirs: &[String],
) -> Result<BTreeMap<String, std::path::PathBuf>, String> {
    let listing = list_source_files(source_dir)?;
    let mut lvl_pc_roots: BTreeSet<String> = BTreeSet::new();
    for entry in &listing.files {
        let parts: Vec<&str> = entry.rel_path.split('/').collect();
        if let Some(idx) = parts.iter().position(|p| p.eq_ignore_ascii_case("_lvl_pc")) {
            if idx + 1 < parts.len() {
                lvl_pc_roots.insert(parts[..=idx].join("/"));
            }
        }
    }
    let in_addon = |lower: &str| {
        addon_dirs.iter().any(|dir| dir == "." || below(lower, &dir.to_ascii_lowercase()).is_some())
    };
    let mut out: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
    // Pass 1: explicit `_lvl_pc` roots first; Pass 2: bare trees and loose archives.
    for under_lvl_pc in [true, false] {
        for entry in &listing.files {
            let lower = entry.rel_path.to_ascii_lowercase();
            let ext = extension(file_name(&lower));
            if PROGRAM_EXTENSIONS.contains(&ext) || is_document(&lower) || in_addon(&lower) {
                continue;
            }
            let root_of = lvl_pc_roots
                .iter()
                .find_map(|root| below(&lower, &root.to_ascii_lowercase()));
            if under_lvl_pc {
                if let Some(rel) = root_of {
                    if let Some(rep) = classify_replacement(rel) {
                        out.entry(rep.target).or_insert_with(|| source_dir.join(&entry.rel_path));
                    }
                }
                continue;
            }
            if root_of.is_some() {
                continue;
            }
            let parts: Vec<&str> = entry.rel_path.split('/').collect();
            let tree = parts[..parts.len().saturating_sub(1)]
                .iter()
                .position(|p| REPLACEMENT_TREES.contains(&p.to_ascii_lowercase().as_str()));
            let rel = match tree {
                Some(idx) => parts[idx..].join("/").to_ascii_lowercase(),
                None => file_name(&lower).to_string(),
            };
            if let Some(rep) = classify_replacement(&rel) {
                out.entry(rep.target).or_insert_with(|| source_dir.join(&entry.rel_path));
            }
        }
    }
    Ok(out)
}

/// A plain note for a replacement that does not change a battle the way its
/// author meant (shown with the mod).
fn replacement_note(target: &str) -> Option<String> {
    match target {
        "shell.lvl" | "inshell.lvl" => Some(
            "Battlefront Eternal draws its own menus: this mod's menu files (shell.lvl) are not used."
                .to_string(),
        ),
        _ => None,
    }
}

/// Lowercase path of `rel` below `root` (a folder path relative to the source,
/// "" for its top), or None when it is not below it.
fn below<'a>(lower: &'a str, root_lower: &str) -> Option<&'a str> {
    if root_lower.is_empty() {
        return Some(lower);
    }
    lower.strip_prefix(root_lower)?.strip_prefix('/')
}

/// The archive's or folder's own name: the lowest-priority hint of its game.
fn name_hint(path: &Path) -> Option<GameFamily> {
    let text = path.file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    if text.contains("swbf2") || text.contains("bf2") || text.contains("2005") {
        Some(GameFamily::Swbf2)
    } else if text.contains("swbf1") || text.contains("bf1") || text.contains("2004") {
        Some(GameFamily::Swbf1)
    } else {
        None
    }
}

/// A readable name from the archive's or folder's own name, else its first add-on's folder.
fn display_name(source_path: &Path, addon_dirs: &[String]) -> String {
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| addon_dirs.first().map(|d| file_name(d).to_string()).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "Custom Mod".to_string());
    let cleaned = stem.replace(['_', '-'], " ");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Custom Mod".to_string()
    } else {
        trimmed.chars().take(80).collect()
    }
}

/// Inspects a mod archive (`.zip` or `.7z`) or folder without writing anything.
/// `prepared_games` is `[2004 prepared, 2005 prepared]`.
pub fn inspect_mod_source(
    source_path: &Path,
    prepared_games: [bool; 2],
) -> Result<(ModInspection, SourceListing), String> {
    let listing = list_source_files(source_path)?;
    if listing.files.is_empty() {
        return Err("This archive or folder is empty.".to_string());
    }
    let left_out = program_files(&listing.files)?;
    let left_out_set: BTreeSet<&str> = left_out.iter().map(String::as_str).collect();
    let mut warnings = Vec::new();
    if !left_out.is_empty() {
        warnings.push(format!(
            "Left out {} program file(s): Battlefront Eternal never runs programs from a mod.",
            left_out.len()
        ));
    }

    // Folders below which the games read files: every `_lvl_pc` directory, by its
    // path as spelled in the source.
    let mut lvl_pc_roots: BTreeSet<String> = BTreeSet::new();
    let mut addme_scripts = Vec::new();
    let mut nested = Vec::new();
    for entry in &listing.files {
        let lower = entry.rel_path.to_ascii_lowercase();
        if file_name(&lower) == "addme.script" {
            addme_scripts.push(entry.rel_path.clone());
        }
        if NESTED_ARCHIVES.contains(&extension(file_name(&lower))) {
            nested.push(file_name(&entry.rel_path).to_string());
        }
        let parts: Vec<&str> = entry.rel_path.split('/').collect();
        if let Some(idx) = parts.iter().position(|p| p.eq_ignore_ascii_case("_lvl_pc")) {
            if idx + 1 < parts.len() {
                lvl_pc_roots.insert(parts[..=idx].join("/"));
            }
        }
    }

    // An add-on: addme.script with a `data/_lvl_pc` (or a bare `_lvl_pc`) beside it.
    let mut addon_dirs: Vec<String> = Vec::new();
    let mut addon_roots: BTreeSet<String> = BTreeSet::new();
    for script in &addme_scripts {
        let dir = parent_dir(script);
        let prefix = if dir.is_empty() { String::new() } else { format!("{}/", dir.to_ascii_lowercase()) };
        let root = lvl_pc_roots.iter().find(|root| {
            let lower = root.to_ascii_lowercase();
            lower == format!("{prefix}data/_lvl_pc") || lower == format!("{prefix}_lvl_pc")
        });
        match root {
            Some(root) => {
                addon_dirs.push(if dir.is_empty() { ".".to_string() } else { dir.to_string() });
                addon_roots.insert(root.clone());
            }
            None => warnings.push(format!(
                "Ignored an add-on script without game files beside it ({script})."
            )),
        }
    }
    addon_dirs.sort();
    let in_addon = |lower: &str| {
        addon_dirs.iter().any(|dir| dir == "." || below(lower, &dir.to_ascii_lowercase()).is_some())
    };

    // Replacements: files below a `_lvl_pc` root outside the add-ons, a bare
    // replacement tree, or a loose archive the games read.
    let mut data_roots: BTreeSet<String> = lvl_pc_roots.difference(&addon_roots).cloned().collect();
    let mut replaces: BTreeMap<String, ModReplacement> = BTreeMap::new();
    let mut notes: BTreeSet<String> = BTreeSet::new();
    let (mut swbf1_marks, mut swbf2_marks) = (0u32, 0u32);
    let mut probes: Vec<String> = addme_scripts.clone();
    for entry in &listing.files {
        let lower = entry.rel_path.to_ascii_lowercase();
        if left_out_set.contains(entry.rel_path.as_str()) || is_document(&lower) {
            continue;
        }
        let root_of = lvl_pc_roots
            .iter()
            .find_map(|root| below(&lower, &root.to_ascii_lowercase()).map(|rel| (root, rel)));
        if let Some((_, rel)) = root_of {
            swbf2_marks += u32::from(swbf2_only(rel));
            swbf1_marks += u32::from(swbf1_only(rel));
        }
        if file_name(&lower) == "mission.lvl" && probes.len() < 32 {
            probes.push(entry.rel_path.clone());
        }
        if in_addon(&lower) {
            continue;
        }
        if let Some((_, rel)) = root_of {
            if let Some(rep) = classify_replacement(rel) {
                replaces.entry(rep.target.clone()).or_insert(rep);
            }
            continue;
        }
        let parts: Vec<&str> = entry.rel_path.split('/').collect();
        let tree = parts[..parts.len().saturating_sub(1)]
            .iter()
            .position(|p| REPLACEMENT_TREES.contains(&p.to_ascii_lowercase().as_str()));
        let (root, rel) = match tree {
            Some(idx) => (parts[..idx].join("/"), parts[idx..].join("/").to_ascii_lowercase()),
            None => (parent_dir(&entry.rel_path).to_string(), file_name(&lower).to_string()),
        };
        if let Some(rep) = classify_replacement(&rel) {
            data_roots.insert(if root.is_empty() { ".".to_string() } else { root });
            replaces.entry(rep.target.clone()).or_insert(rep);
        }
    }
    for target in replaces.keys() {
        if let Some(note) = replacement_note(target) {
            notes.insert(note);
        }
    }

    if addon_dirs.is_empty() && replaces.is_empty() {
        let mut message = "No Battlefront or Battlefront II mod files were found in this archive or folder.".to_string();
        if let Some(inner) = nested.first() {
            message.push_str(&format!(" It holds another archive ({inner}): unpack that first, then add the unpacked folder."));
        }
        return Err(message);
    }

    let mut kinds: BTreeSet<ModKind> = replaces.values().map(|r| r.kind).collect();
    if !addon_dirs.is_empty() {
        kinds.insert(ModKind::Map);
        if replaces.values().any(|r| matches!(r.kind, ModKind::Side | ModKind::Other)) {
            kinds.insert(ModKind::TotalConversion);
        }
    }

    // Which game: the compiled scripts decide (PROVEN on both games' files: the
    // 2004 game's chunks start `ESC Lua 0x40`, the 2005 game's `ESC Lua 0x50`).
    let probed = read_probe_files(source_path, listing.format, &probes, MAX_PROBE_BYTES)?;
    let (mut lua1, mut lua2) = (0u32, 0u32);
    for bytes in probed.values() {
        match lua_family(bytes) {
            Some(GameFamily::Swbf1) => lua1 += 1,
            Some(GameFamily::Swbf2) => lua2 += 1,
            None => {}
        }
    }
    let game = if lua2 > 0 && lua1 == 0 {
        GameFamily::Swbf2
    } else if lua1 > 0 && lua2 == 0 {
        GameFamily::Swbf1
    } else if swbf2_marks > swbf1_marks {
        GameFamily::Swbf2
    } else if swbf1_marks > swbf2_marks {
        GameFamily::Swbf1
    } else if let Some(hint) = name_hint(source_path) {
        hint
    } else {
        warnings.push(
            "Its files do not say which game it is for: it is treated as a Battlefront II (2005) mod."
                .to_string(),
        );
        GameFamily::Swbf2
    };

    let replaces: Vec<ModReplacement> = replaces.into_values().collect();
    let kinds: Vec<ModKind> = kinds.into_iter().collect();
    let impact = classify_impact(&kinds, &replaces, !addon_dirs.is_empty());
    let suggested_name = display_name(source_path, &addon_dirs);
    let game_ready = match game {
        GameFamily::Swbf1 => prepared_games[0],
        GameFamily::Swbf2 => prepared_games[1],
    };
    warnings.extend(notes);
    let inspection = ModInspection {
        source_path: source_path.to_path_buf(),
        format: listing.format,
        suggested_id: slugify_mod_id(&suggested_name),
        suggested_name,
        game,
        kinds,
        impact,
        file_count: u32::try_from(listing.files.len() - left_out.len()).unwrap_or(u32::MAX),
        total_bytes: listing
            .files
            .iter()
            .filter(|f| !left_out_set.contains(f.rel_path.as_str()))
            .map(|f| f.size_bytes)
            .sum(),
        addon_dirs,
        data_roots: data_roots.into_iter().collect(),
        replaces,
        warnings,
        needs_game_prepared: !game_ready,
        left_out,
    };
    Ok((inspection, listing))
}

/// The player-facing name of a source format.
pub fn format_label(format: SourceFormat) -> &'static str {
    match format {
        SourceFormat::Directory => "folder",
        SourceFormat::Zip => "ZIP archive",
        SourceFormat::SevenZip => "7z archive",
        SourceFormat::Rar => "RAR archive",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_targets_follow_the_tree_they_sit_in() {
        let side = classify_replacement("side/aaa.lvl").unwrap();
        assert_eq!((side.kind, side.target.as_str()), (ModKind::Side, "side/aaa.lvl"));
        assert_eq!(classify_replacement("sound/zzz.lvl").unwrap().kind, ModKind::Sound);
        assert_eq!(classify_replacement("movies/intro.mvs").unwrap().kind, ModKind::Interface);
        assert_eq!(classify_replacement("qqq/qqq9.lvl").unwrap().kind, ModKind::Map);
        assert_eq!(classify_replacement("common.lvl").unwrap().kind, ModKind::Other);
        assert_eq!(classify_replacement("shell.lvl").unwrap().kind, ModKind::Interface);
        assert!(classify_replacement("side/aaa.lvl.req").is_none());
        assert!(classify_replacement("docs/readme.txt").is_none());

        // Loose stock side, world and sound archives normalize to their tree targets.
        let loose_side = classify_replacement("cis.lvl").unwrap();
        assert_eq!((loose_side.kind, loose_side.target.as_str()), (ModKind::Side, "side/cis.lvl"));
        let loose_map = classify_replacement("tat2.lvl").unwrap();
        assert_eq!((loose_map.kind, loose_map.target.as_str()), (ModKind::Map, "tat/tat2.lvl"));
        let loose_bnk = classify_replacement("common.bnk").unwrap();
        assert_eq!((loose_bnk.kind, loose_bnk.target.as_str()), (ModKind::Sound, "sound/common.bnk"));
        let loose_snd = classify_replacement("cw.lvl").unwrap();
        assert_eq!((loose_snd.kind, loose_snd.target.as_str()), (ModKind::Sound, "sound/cw.lvl"));
        let extra = classify_replacement("v1.3patch_strings.lvl").unwrap();
        assert_eq!((extra.kind, extra.target.as_str()), (ModKind::Other, "v1.3patch_strings.lvl"));

        let menu_only = [ModReplacement { kind: ModKind::Interface, target: "shell.lvl".into() }];
        assert!(!has_preparable_replacements(&menu_only, GameFamily::Swbf2));
        assert!(has_preparable_replacements(&menu_only, GameFamily::Swbf1));
        assert!(has_preparable_replacements(&[loose_side], GameFamily::Swbf2));
    }

    #[test]
    fn layout_markers_tell_the_games_apart() {
        assert!(swbf2_only("ingame.lvl"));
        assert!(swbf2_only("fpm/abc.lvl"));
        assert!(!swbf2_only("side/abc.lvl"));
        assert!(swbf1_only("common/eng/common.lvl"));
        assert!(swbf1_only("load/load.lvl"));
        assert!(!swbf1_only("common/zzz.lvl"));
        assert_eq!(lua_family(b"xx\x1bLua\x50\x01"), Some(GameFamily::Swbf2));
        assert_eq!(lua_family(b"\x1bLua\x40\x01"), Some(GameFamily::Swbf1));
        assert_eq!(lua_family(b"\x1bLua\x40 \x1bLua\x50"), None);
        assert_eq!(lua_family(b"plain"), None);
    }

    #[test]
    fn programs_are_left_out_and_injected_libraries_refused() {
        let entry = |p: &str| SourceFileEntry { rel_path: p.to_string(), size_bytes: 1.0 };
        let left = program_files(&[entry("Pack/setup.exe"), entry("Pack/run.bat"), entry("Pack/a.lvl")]).unwrap();
        assert_eq!(left, vec!["Pack/setup.exe".to_string(), "Pack/run.bat".to_string()]);
        let refused = program_files(&[entry("Pack/d3d9.dll")]).unwrap_err();
        assert!(refused.contains("d3d9.dll") && refused.contains("never loads"), "{refused}");
        let game = program_files(&[entry("GameData/BattlefrontII.exe")]).unwrap_err();
        assert!(game.contains("game's own program"), "{game}");
    }
}
