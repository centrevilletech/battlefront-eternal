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
//! game uses, then from the archive's own name; when nothing says, the player
//! chooses. Mods are data: an injected library or a replacement of the game's
//! program is refused, any other program is left out and never installed. The
//! Shader Patch bundled with a mod (or on its own) keeps its settings and data
//! for the look it gives, and its programs are left out.
//!
//! An archive may hold several folders laid out like `data/_lvl_pc` that give
//! the same files: a main set beside optional, alternative or backup copies.
//! One set is used, never a mix: the main one (see [`choose_roots`]); the
//! others are named in a note.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bfe_content::mods::{classify_impact, slugify_mod_id, ModKind, ModRecord, ModReplacement};
use bfe_family::GameFamily;

use crate::mods::archive_io::{
    list_source_files, read_probe_files, SourceFileEntry, SourceListing, MAX_PROBE_BYTES,
};
use crate::mods::{package, ModInspection, SourceFormat};

/// Header of a compiled Lua 4.0 chunk (the 2004 game's scripts).
const LUA40_MAGIC: &[u8] = b"\x1bLua\x40";

/// Header of a compiled Lua 5.0 chunk (the 2005 game's scripts).
const LUA50_MAGIC: &[u8] = b"\x1bLua\x50";

/// Programs, scripts for a command shell and installers: never installed.
const PROGRAM_EXTENSIONS: &[&str] = &[
    "exe", "dll", "so", "dylib", "asi", "msi", "bat", "cmd", "sh", "ps1", "vbs", "com", "scr",
    "jar", "appimage", "reg", "lnk",
];

/// Libraries: a separate tool's own are left out with it; one where the game's program would
/// load it is refused.
const LIBRARY_EXTENSIONS: &[&str] = &["dll", "so", "dylib"];

/// Libraries the games' programs (or Windows, for them) load by name from the game's own
/// folder, including the games' own: shipping one anywhere is a way into the game's program.
const PROXY_LIBRARIES: &[&str] = &[
    "d3d8.dll", "d3d9.dll", "d3d10.dll", "d3d11.dll", "dxgi.dll", "ddraw.dll", "dinput.dll", "dinput8.dll",
    "dsound.dll", "winmm.dll", "version.dll", "xinput1_3.dll", "msacm32.dll", "wininet.dll", "opengl32.dll",
    "binkw32.dll", "eax.dll", "unicows.dll", "steam_api.dll", "galaxy.dll", "galaxypeer.dll", "mss32.dll",
];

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

/// Words in a folder's name that mark a set of files not meant to be installed with the main
/// one: an optional, alternative or backup copy.
const VARIANT_WORDS: &[&str] = &[
    "optional", "option", "options", "alt", "alternate", "alternative", "alternatives", "variant", "variants",
    "backup", "backups", "original", "originals", "orig", "old", "vanilla", "uninstall", "unused", "extra", "extras",
];

/// The Shader Patch's settings file: the folder holding it is where the Shader Patch was put
/// (the game's folder), its library and its `data/shaderpatch/` folder beside it.
pub const SHADER_PATCH_SETTINGS: &str = "shader patch.yml";

/// What the player is told of a Shader Patch kept with a mod.
pub const SHADER_PATCH_NOTE: &str = "Kept the Shader Patch's settings and data, for the look it gives (Battlefront \
     Eternal draws it itself); its programs are left out.";

/// What the player is told of a mod that only brings Shader Patch effects presets.
const PRESETS_NOTE: &str = "Kept its Shader Patch effects presets, for the look they give.";

/// What the player is told when nothing in a mod says which game it is for.
pub const GAME_UNKNOWN_NOTE: &str = "Its files do not say which game it is for: choose it before installing.";

fn extension(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, ext)| ext)
}

fn file_name(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

fn parent_dir(rel: &str) -> &str {
    rel.rfind('/').map_or("", |idx| &rel[..idx])
}

/// Whether a file is a program, a library or a script for a command shell (never installed).
pub(crate) fn is_program(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    PROGRAM_EXTENSIONS.contains(&extension(file_name(&lower)))
}

/// Whether a path lies in the Shader Patch's data folder (lowercase input): data for the look
/// it gives, never a game file or a replacement.
fn in_shader_patch_data(lower: &str) -> bool {
    lower.starts_with("data/shaderpatch/") || lower.contains("/data/shaderpatch/")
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

/// The folders where the game's own program would be (lowercase): the top of the source (unless
/// it holds a `GameData` folder, where the program is instead), a `GameData` folder, and the
/// folder holding a `data/_lvl_pc` tree or an `addon` folder that is not itself an add-on.
fn game_folders(files: &[SourceFileEntry]) -> BTreeSet<String> {
    let lower: Vec<String> = files.iter().map(|f| f.rel_path.to_ascii_lowercase()).collect();
    let addons: BTreeSet<&str> = lower.iter().filter(|p| file_name(p) == "addme.script").map(|p| parent_dir(p)).collect();
    let mut out = BTreeSet::new();
    if !lower.iter().any(|p| p.starts_with("gamedata/")) {
        out.insert(String::new());
    }
    for path in &lower {
        let parts: Vec<&str> = path.split('/').collect();
        for (index, segment) in parts.iter().enumerate().take(parts.len().saturating_sub(1)) {
            let above = parts[..index].join("/");
            let below_is = |name: &str| parts.get(index + 1) == Some(&name);
            if *segment == "gamedata" {
                out.insert(parts[..=index].join("/"));
            } else if ((*segment == "data" && below_is("_lvl_pc")) || *segment == "addon")
                && !addons.contains(above.as_str())
            {
                out.insert(above);
            }
        }
    }
    out
}

/// The folders (lowercase, "" for the top) where the Shader Patch was put: those holding its
/// settings file.
pub fn shader_patch_roots(files: &[SourceFileEntry]) -> BTreeSet<String> {
    files
        .iter()
        .map(|f| f.rel_path.to_ascii_lowercase())
        .filter(|p| file_name(p) == SHADER_PATCH_SETTINGS)
        .map(|p| parent_dir(&p).to_string())
        .collect()
}

/// Whether a file (lowercase path) belongs to a Shader Patch put in one of `roots`: it lies in
/// that folder itself or in its `data/shaderpatch/` folder.
fn in_shader_patch(lower: &str, roots: &BTreeSet<String>) -> bool {
    let dir = parent_dir(lower);
    roots.iter().any(|root| dir == root || below(lower, root).is_some_and(|rel| rel.starts_with("data/shaderpatch/")))
}

/// Refuses a mod that needs the game's program changed or a library loaded into it (a
/// library where the game's program would load it, a known library name it loads anywhere,
/// an `.asi` plug-in), and returns the other program files, which are left out of the
/// install: a separate tool's own folder with its program and libraries, for example. The
/// Shader Patch's own library and programs are left out too: Battlefront Eternal draws the
/// look it gives itself and never loads its library.
pub(super) fn program_files(files: &[SourceFileEntry]) -> Result<Vec<String>, String> {
    let game_folders = game_folders(files);
    let shader_patch = shader_patch_roots(files);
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
        let injected = ext == "asi"
            || PROXY_LIBRARIES.contains(&name)
            || (LIBRARY_EXTENSIONS.contains(&ext) && game_folders.contains(parent_dir(&lower)));
        if injected && !(ext != "asi" && in_shader_patch(&lower, &shader_patch)) {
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

/// Returns the numeric slot (`"1"`, `"9"`, `"10"`, ...) when `rel` names a 2005
/// root user script archive (`user_script_<N>.lvl`), else `None`.
pub fn user_script_slot(rel: &str) -> Option<&str> {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let rest = name
        .strip_prefix("user_script_")
        .or_else(|| {
            (name.len() > "user_script_.lvl".len()
                && name[.."user_script_".len()].eq_ignore_ascii_case("user_script_"))
            .then(|| &name["user_script_".len()..])
        })?;
    let slot = rest
        .strip_suffix(".lvl")
        .or_else(|| {
            (rest.len() > 4 && rest[rest.len() - 4..].eq_ignore_ascii_case(".lvl"))
                .then(|| &rest[..rest.len() - 4])
        })?;
    (!slot.is_empty() && slot.bytes().all(|b| b.is_ascii_digit())).then_some(slot)
}

/// First-person models only the 2005 game has. Both games have an `fpm/` folder, and every
/// file name in the 2004 game's is in the 2005 game's too.
const SWBF2_ONLY_FPM: &[&str] = &[
    "all/allbothn.lvl", "all/alleng.lvl", "all/allhstat.lvl", "all/allhstrm.lvl", "all/allleia.lvl",
    "all/alllstat.lvl", "all/alllstrm.lvl", "cis/cisfett.lvl", "cis/cisoff.lvl", "imp/impboba.lvl",
    "rep/repcomm.lvl", "rep/repfelsn.lvl",
];

/// File names only the 2005 game's `data/_lvl_pc` holds (lowercase, relative to a root).
fn swbf2_only(rel_under_root: &str) -> bool {
    matches!(rel_under_root, "ingame.lvl" | "inshell.lvl" | "global.lvl")
        || rel_under_root.strip_prefix("fpm/").is_some_and(|name| SWBF2_ONLY_FPM.contains(&name))
        || rel_under_root == "sound/global.lvl"
        || (!rel_under_root.contains('/') && user_script_slot(rel_under_root).is_some())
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

/// The stock planet a loose world archive belongs to (`spa` for `spa_sky.lvl`, `tat` for
/// `tat2_prop.lvl`): three letters a stock map's name starts with, then a digit or `_`.
fn stock_planet_of(stem: &str) -> Option<&str> {
    let planet = stem.get(..3)?;
    let next = stem[3..].chars().next()?;
    let known = STOCK_MAP_STEMS.iter().any(|map| map.starts_with(planet));
    (known && (next.is_ascii_digit() || next == '_')).then_some(planet)
}

/// Whether `folder` is a map's own folder for the file `name` (`tat` for `tat2.lvl`, `spa`
/// for `spa_sky.lvl`): three letters the file's name starts with, then a digit or `_`.
fn planet_folder(folder: &str, name: &str) -> bool {
    let (folder, name) = (folder.to_ascii_lowercase(), name.to_ascii_lowercase());
    folder.len() == 3
        && folder.bytes().all(|b| b.is_ascii_alphabetic())
        && name.ends_with(".lvl")
        && name
            .strip_prefix(folder.as_str())
            .and_then(|rest| rest.chars().next())
            .is_some_and(|next| next.is_ascii_digit() || next == '_')
}

/// Whether a folder's name marks an optional, alternative or backup set of files.
fn is_variant_folder(root: &str) -> bool {
    root.split('/').any(|segment| {
        segment
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| VARIANT_WORDS.contains(&word.to_ascii_lowercase().as_str()))
    })
}

/// An explicitly optional folder and, when present, the choice immediately below it.
/// Match a word in the packaging, never a file name or a path inside game data.
/// The broader variant hints (e.g. "Old" in a map's name) are too weak to drop add-ons.
fn optional_branch(path: &str) -> Option<&str> {
    for (end, _) in path.match_indices('/') {
        let folder = file_name(&path[..end]);
        if folder.eq_ignore_ascii_case("_lvl_pc") {
            break;
        }
        if folder.split(|c: char| !c.is_alphanumeric()).any(|word| word.eq_ignore_ascii_case("optional")) {
            let choice = path[end + 1..].split_once('/').map(|(name, _)| name);
            return Some(match choice {
                Some(name) if !name.eq_ignore_ascii_case("data") && !name.eq_ignore_ascii_case("_lvl_pc") => {
                    &path[..end + 1 + name.len()]
                }
                _ => &path[..end],
            });
        }
    }
    None
}

/// Files to omit from discovery, by path. A separately supplied optional mod still
/// works when there is no main add-on or replacement alongside it.
fn bundled_options(files: &[SourceFileEntry]) -> BTreeMap<&str, &str> {
    let mut options = BTreeMap::new();
    let mut main = false;
    for file in files {
        let path = file.rel_path.as_str();
        if let Some(branch) = optional_branch(path) {
            options.insert(path, branch);
        } else if !main {
            let lower = path.to_ascii_lowercase();
            main = file_name(&lower) == "addme.script"
                || (!is_document(&lower)
                    && !in_shader_patch_data(&lower)
                    && classify_replacement(file_name(&lower)).is_some()
                    && !is_variant_folder(parent_dir(&lower)));
        }
    }
    if !main {
        options.clear();
    }
    options
}

/// Every folder named `_lvl_pc` with files below it, as spelled in the source.
fn lvl_pc_roots_of<'a>(files: impl IntoIterator<Item = &'a SourceFileEntry>) -> BTreeSet<String> {
    let mut roots = BTreeSet::new();
    for entry in files {
        let parts: Vec<&str> = entry.rel_path.split('/').collect();
        if let Some(idx) = parts.iter().position(|p| p.eq_ignore_ascii_case("_lvl_pc")) {
            if idx + 1 < parts.len() {
                roots.insert(parts[..=idx].join("/"));
            }
        }
    }
    roots
}

/// Where a file outside the add-ons sits for the games: the folder laid out like the game's
/// `data/_lvl_pc` that holds it (as spelled in the source, "" for the top), its path below
/// that folder (lowercase), and whether that folder is a `_lvl_pc` folder itself. A file in a
/// bare tree (`side/`, `sound/`, a map's own folder such as `tat/`) sits in the folder above
/// the tree; a loose file sits in its own folder.
fn replacement_place(rel_path: &str, lvl_pc_roots: &BTreeSet<String>) -> (String, String, bool) {
    let lower = rel_path.to_ascii_lowercase();
    if let Some((root, rel)) = lvl_pc_roots.iter().find_map(|root| below(&lower, &root.to_ascii_lowercase()).map(|rel| (root, rel))) {
        return (root.clone(), rel.to_string(), true);
    }
    let parts: Vec<&str> = rel_path.split('/').collect();
    let folders = &parts[..parts.len().saturating_sub(1)];
    let name = parts.last().copied().unwrap_or("");
    let tree = folders
        .iter()
        .position(|p| REPLACEMENT_TREES.contains(&p.to_ascii_lowercase().as_str()))
        .or_else(|| folders.last().filter(|folder| planet_folder(folder, name)).map(|_| folders.len() - 1));
    match tree {
        Some(idx) => (parts[..idx].join("/"), parts[idx..].join("/").to_ascii_lowercase(), false),
        None => (parent_dir(rel_path).to_string(), file_name(&lower).to_string(), false),
    }
}

/// The replacement files found in one folder laid out like `data/_lvl_pc`.
struct RootFiles {
    /// Whether the folder is a `_lvl_pc` folder itself (not a bare tree or loose files).
    lvl_pc: bool,
    /// What its files replace, by target.
    targets: BTreeMap<String, ModReplacement>,
    files: usize,
}

fn expanded_folder(lower: &str) -> &str {
    lower.strip_suffix("/data/_lvl_pc").or_else(|| lower.strip_suffix("/_lvl_pc")).unwrap_or(lower)
}

fn named_part(folder: &str) -> Option<u32> {
    match file_name(folder) {
        "maps" => Some(1),
        "sides" => Some(2),
        "spacemaps" => Some(3),
        _ => None,
    }
}

/// Expanded installers can keep each numbered part in its own directory.
fn expanded_part(root: &str) -> Option<u32> {
    let lower = root.to_ascii_lowercase();
    let folder = expanded_folder(&lower);
    named_part(folder).or_else(|| crate::mods::installer::part_number(folder))
}

/// Before generation 21 a shared target made a named sibling part look like a
/// duplicate. The files stayed in source, but the recorded roots excluded them.
/// Only recover siblings the installer explicitly put aside. A chosen variant
/// or a missing original must never be replaced with another copy.
pub(super) fn recover_expanded_parts(source: &Path, record: &mut ModRecord) -> Result<bool, String> {
    let aside = |note: &str| note.starts_with("Used the files in ") && note.contains(". Not used: ");
    if record.game != GameFamily::Swbf2 || record.prepared_generation.is_some_and(|generation| generation >= 21)
        || !record.problems.iter().any(|note| aside(note))
    {
        return Ok(false);
    }
    let sibling = |root: &str| {
        let lower = root.to_ascii_lowercase();
        let folder = expanded_folder(&lower);
        let Some(part) = named_part(folder) else { return false };
        !is_variant_folder(root) && record.data_roots.iter().any(|other| {
            let lower = other.to_ascii_lowercase();
            let other = expanded_folder(&lower);
            parent_dir(other) == parent_dir(folder) && named_part(other).is_some_and(|n| n != part)
        })
    };
    let (seen, _) = inspect_mod_source(source, [false, true])?;
    if seen.addon_dirs != record.addon_dirs || seen.data_roots.len() <= record.data_roots.len()
        || !record.data_roots.iter().all(|root| seen.data_roots.contains(root))
        || !record.replaces.iter().all(|target| seen.replaces.contains(target))
    {
        return Ok(false);
    }
    for root in seen.data_roots.iter().filter(|root| !record.data_roots.contains(root)) {
        let name = shown_root(root);
        let set_aside = record.problems.iter().any(|note| {
            aside(note) && note.split_once(". Not used: ").is_some_and(|(_, omitted)| omitted.contains(&name))
        });
        if !sibling(root) || !set_aside {
            return Ok(false);
        }
    }
    record.data_roots = seen.data_roots;
    record.replaces = seen.replaces;
    record.kinds = seen.kinds;
    record.problems.retain(|note| !aside(note));
    record.problems.extend(seen.warnings.into_iter().filter(|note| aside(note) || note.ends_with(" in package order.")));
    Ok(true)
}

/// The folders whose files are used, in the order they take precedence, and the ones left
/// aside. A folder named as an optional, alternative or backup set is left aside when a main
/// one is there; a folder giving files a kept folder already gives is another copy of them and
/// is left aside too (the main set is used, never a mix), unless both are numbered parts of
/// one package (`Part 2` lays over `Part 1`). The main set comes first: a `_lvl_pc` folder,
/// then the shallowest, then the one with the most files, then by name.
fn choose_roots(groups: &BTreeMap<String, RootFiles>) -> (Vec<String>, Vec<String>) {
    let depth = |root: &str| if root.is_empty() { 0 } else { root.matches('/').count() + 1 };
    let mut order: Vec<&String> = groups.keys().collect();
    order.sort_by_key(|root| {
        let group = &groups[*root];
        (is_variant_folder(root), !group.lvl_pc, depth(root), std::cmp::Reverse(expanded_part(root)),
         std::cmp::Reverse(group.files), (*root).clone())
    });
    let any_main = order.iter().any(|root| !is_variant_folder(root));
    let (mut kept, mut aside) = (Vec::new(), Vec::new());
    let mut given: BTreeMap<&str, &str> = BTreeMap::new();
    for root in order {
        let group = &groups[root];
        let competes = group.targets.keys().any(|t| given.get(t.as_str()).is_some_and(|by| {
            !matches!((expanded_part(by), expanded_part(root)), (Some(first), Some(second)) if first != second)
        }));
        if (any_main && is_variant_folder(root)) || competes {
            aside.push(root.clone());
        } else {
            for target in group.targets.keys() {
                given.entry(target.as_str()).or_insert(root.as_str());
            }
            kept.push(root.clone());
        }
    }
    (kept, aside)
}

/// A folder laid out like `data/_lvl_pc` as the player knows it: the folder above `data`.
fn shown_root(root: &str) -> String {
    let lower = root.to_ascii_lowercase();
    let cut = ["/data/_lvl_pc", "data/_lvl_pc", "/_lvl_pc", "_lvl_pc"].iter().find_map(|end| lower.strip_suffix(end).map(str::len));
    let shown = &root[..cut.unwrap_or(root.len())];
    if shown.is_empty() { "the archive's top folder".to_string() } else { format!("\"{shown}\"") }
}

/// What a file below a `_lvl_pc` root replaces, from its place in the tree
/// (`rel` lowercase, relative to the root). None for files the games do not read.
fn classify_replacement(rel: &str) -> Option<ModReplacement> {
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() || is_document(rel) || crate::mods::options::is_idle_option_backup(rel) {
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
                } else if let Some(planet) = stock_planet_of(stem) {
                    // Another world archive of a stock planet (its sky, its props).
                    (ModKind::Map, format!("{planet}/{rel}"))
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
/// when prepared for `family`. The 2005 game reads mission tables from `shell.lvl`.
pub fn has_preparable_replacements(replaces: &[ModReplacement], family: GameFamily) -> bool {
    replaces.iter().any(|rep| {
        let t = rep.target.as_str();
        match family {
            GameFamily::Swbf2 => {
                !matches!(t, "inshell.lvl" | "custom_gc_10.lvl")
                    && !t.starts_with("movies/")
            }
            GameFamily::Swbf1 => t != "inshell.lvl",
        }
    })
}

/// An addme script alone is not a playable add-on.
pub const SCRIPT_ONLY_NOT_YET: &str = "The add-on scripts have no game data to prepare. Add the complete mod, including \
     its game files.";

/// Whether an installed add-on folder (`addon_dir` below `source_dir`, "." for its top) has
/// game files of its own beside its script: a `data/_lvl_pc` (or bare `_lvl_pc`) folder.
pub fn addon_has_game_files(source_dir: &Path, addon_dir: &str) -> bool {
    let dir = if addon_dir == "." { source_dir.to_path_buf() } else { source_dir.join(addon_dir) };
    let child = |parent: &Path, name: &str| {
        std::fs::read_dir(parent).ok()?.flatten().map(|e| e.path()).find(|p| {
            p.is_dir() && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
    };
    child(&dir, "_lvl_pc").is_some() || child(&dir, "data").and_then(|data| child(&data, "_lvl_pc")).is_some()
}

/// Whether `root` (a `_lvl_pc` folder) is the game files of the add-on whose folder is
/// `prefix` (lowercase, with a trailing `/`, or "" for the top).
fn addon_root_of(prefix: &str, root: &str) -> bool {
    let lower = root.to_ascii_lowercase();
    lower == format!("{prefix}data/_lvl_pc") || lower == format!("{prefix}_lvl_pc")
}

/// Maps each normalized replacement target (e.g. `"side/cis.lvl"`, `"tat/tat2.lvl"`,
/// `"ingame.lvl"`) to its extracted file under `source_dir`, skipping files inside
/// add-ons with game files of their own, program files and documents. Only the folders
/// in `data_roots` are read (the ones the inspection kept; all when it is empty), and
/// the same main set wins as at inspection (see [`choose_roots`]).
pub fn resolve_replacement_sources(
    source_dir: &Path,
    addon_dirs: &[String],
    data_roots: &[String],
) -> Result<BTreeMap<String, std::path::PathBuf>, String> {
    let listing = list_source_files(source_dir)?;
    let optional = bundled_options(&listing.files);
    let files = || listing.files.iter().filter(|f| !optional.contains_key(f.rel_path.as_str()));
    let lvl_pc_roots = lvl_pc_roots_of(files());
    let data_addons: Vec<&String> = addon_dirs
        .iter()
        .filter(|dir| {
            let prefix = if *dir == "." { String::new() } else { format!("{}/", dir.to_ascii_lowercase()) };
            lvl_pc_roots.iter().any(|root| addon_root_of(&prefix, root))
        })
        .collect();
    let in_addon = |lower: &str| {
        data_addons.iter().any(|dir| *dir == "." || below(lower, &dir.to_ascii_lowercase()).is_some())
    };
    let named = |folder: &str| {
        let folder = if folder.is_empty() { "." } else { folder };
        data_roots.iter().any(|root| root.eq_ignore_ascii_case(folder))
    };
    let mut groups: BTreeMap<String, RootFiles> = BTreeMap::new();
    let mut paths: BTreeMap<(String, String), std::path::PathBuf> = BTreeMap::new();
    for entry in files() {
        let lower = entry.rel_path.to_ascii_lowercase();
        let ext = extension(file_name(&lower));
        if PROGRAM_EXTENSIONS.contains(&ext) || is_document(&lower) || in_addon(&lower) || in_shader_patch_data(&lower) {
            continue;
        }
        let (root, rel, under_lvl_pc) = replacement_place(&entry.rel_path, &lvl_pc_roots);
        // A record written before map folders counted as trees names a loose file's own folder.
        if !data_roots.is_empty() && !named(&root) && !named(parent_dir(&entry.rel_path)) {
            continue;
        }
        if let Some(rep) = classify_replacement(&rel) {
            paths.entry((root.clone(), rep.target.clone())).or_insert_with(|| source_dir.join(&entry.rel_path));
            let group = groups.entry(root).or_insert_with(|| RootFiles { lvl_pc: under_lvl_pc, targets: BTreeMap::new(), files: 0 });
            group.files += 1;
            group.targets.entry(rep.target.clone()).or_insert(rep);
        }
    }
    let (kept, _) = choose_roots(&groups);
    let mut out: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
    for root in kept {
        for target in groups[&root].targets.keys() {
            if let Some(path) = paths.get(&(root.clone(), target.clone())) {
                out.entry(target.clone()).or_insert_with(|| path.clone());
            }
        }
    }
    Ok(out)
}

pub(super) const SHELL_NOTE: &str = "Battlefront Eternal draws its own menus. In Battlefront II, it reads the mission \
    list from shell.lvl, including supported eras and modes.";

/// An installed mod may still have the old notices from before mission lists were read.
pub(super) fn refresh_shell_notes(problems: &mut Vec<String>) {
    problems.retain(|note| !(note.starts_with("Its add-on script (") && note.ends_with("cannot prepare yet. It is kept with the mod.")));
    for note in problems {
        if note == "Battlefront Eternal draws its own menus: this mod's menu files (shell.lvl) are not used." {
            *note = SHELL_NOTE.to_string();
        }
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

/// The archive's or folder's own name: the lowest-priority hint of its game. A year says it
/// first ("Battlefront 2004" is not "Battlefront 2").
fn name_hint(path: &Path) -> Option<GameFamily> {
    let text = path.file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    let squashed: String = text.chars().filter(char::is_ascii_alphanumeric).collect();
    let says = |words: &[&str]| words.iter().any(|word| squashed.contains(word));
    if says(&["2005"]) {
        Some(GameFamily::Swbf2)
    } else if says(&["2004"]) {
        Some(GameFamily::Swbf1)
    } else if says(&["swbf2", "bf2", "battlefrontii", "battlefront2"]) {
        Some(GameFamily::Swbf2)
    } else if says(&["swbf1", "bf1", "battlefront1"]) {
        Some(GameFamily::Swbf1)
    } else {
        None
    }
}

/// Some replacement packs contain only files common to both games. Even an
/// offline inspection can resolve a published archive name. This hint never
/// assigns a mod id or substitutes for verifying a pinned archive.
fn bundled_archive_game(path: &Path) -> Option<GameFamily> {
    use crate::mods::catalogue::{bundled_catalogue, matches_file_name, Catalogue};

    static BUNDLED: std::sync::OnceLock<Catalogue> = std::sync::OnceLock::new();
    let name = path.file_name()?.to_str()?;
    let mut games = BUNDLED.get_or_init(bundled_catalogue).mods.iter()
        .filter(|entry| entry.sha256.is_none() && entry.file_names.iter().any(|n| matches_file_name(name, n)))
        .map(|entry| entry.game);
    let game = games.next()?;
    games.all(|g| g == game).then_some(game)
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

/// Inspects a mod archive (`.zip`, `.7z`, `.rar`), folder or installer program without
/// writing anything. `prepared_games` is `[2004 prepared, 2005 prepared]`.
pub fn inspect_mod_source(
    source_path: &Path,
    prepared_games: [bool; 2],
) -> Result<(ModInspection, SourceListing), String> {
    inspect_with_cancel(source_path, prepared_games, &crate::mods::CancelToken::new())
}

pub(super) fn inspect_with_cancel(
    source_path: &Path, prepared_games: [bool; 2], cancel: &crate::mods::CancelToken,
) -> Result<(ModInspection, SourceListing), String> {
    if cancel.is_cancelled() {
        return Err(super::CANCELLED_MSG.to_string());
    }
    if let Some(layers) = package::open_layers(source_path, 1, cancel)? {
        return inspect_layers(source_path, &layers, prepared_games);
    }
    let listing = list_source_files(source_path)?;
    let format = listing.format;
    let mut probe = |paths: &[String]| read_probe_files(source_path, format, paths, MAX_PROBE_BYTES);
    inspect_listing(source_path, listing, &mut probe, None, prepared_games)
}

/// Inspects the files a package's layers leave (installers, or the parts of a package
/// published as several downloads) laid over each other in order. Their scripts are read
/// once they are unpacked, so the game comes from their layout and names here.
pub fn inspect_layers(
    source_path: &Path,
    layers: &[package::Layer],
    prepared_games: [bool; 2],
) -> Result<(ModInspection, SourceListing), String> {
    let format = if layers.iter().all(package::Layer::is_installer) {
        SourceFormat::Installer
    } else {
        layers.first().map_or(SourceFormat::Directory, |l| l.listing.format)
    };
    let listing = package::merged_listing(layers, format);
    // Checked before anything is unpacked (each layer was checked on its own when listed).
    if listing.total_bytes > crate::mods::archive_io::MAX_MOD_BYTES {
        return Err(crate::mods::archive_io::TOO_LARGE_MSG.to_string());
    }
    // A lone installer program names the mod by its own title; an archive by its own name.
    let title = match layers {
        [only] if matches!(only.source, package::LayerSource::Installer(_)) => Some(only.part.title.clone()),
        _ => None,
    };
    let mut no_probe = |_: &[String]| Ok(BTreeMap::new());
    let (mut inspection, listing) = inspect_listing(source_path, listing, &mut no_probe, title.as_deref(), prepared_games)?;
    let installers: Vec<&package::Layer> = layers.iter().filter(|l| l.is_installer()).collect();
    let mut notes = Vec::new();
    if let Some(first) = installers.first() {
        let kind = crate::mods::installer::InstallerKind::label_of(&first.part.kind);
        notes.push(if installers.len() == 1 {
            format!("Read from its installer program ({kind}, \"{}\"), as data: the installer is never run.", first.part.title)
        } else {
            let titles: Vec<String> = installers.iter().map(|l| format!("\"{}\"", l.part.title)).collect();
            format!(
                "Read from its {} installer programs ({}), in this order, as data: no installer is ever run.",
                installers.len(),
                titles.join(", ")
            )
        });
        notes.push(package::NO_SHORTCUTS_NOTE.to_string());
    }
    for note in layers.iter().flat_map(|l| &l.notes) {
        if !notes.contains(note) {
            notes.push(note.clone());
        }
    }
    notes.append(&mut inspection.warnings);
    inspection.warnings = notes;
    inspection.parts = layers.iter().map(|l| l.part.clone()).collect();
    // The release: the first one a given layer says, else one an installed layer kept says.
    let installed = |l: &&package::Layer| matches!(l.source, package::LayerSource::Installed(_));
    let (kept, given): (Vec<&package::Layer>, Vec<&package::Layer>) = layers.iter().partition(installed);
    inspection.release = given.iter().chain(&kept).find_map(|l| l.part.version.clone());
    Ok((inspection, listing))
}

/// Reads the given files' first bytes, by path.
type Probe<'a> = dyn FnMut(&[String]) -> Result<BTreeMap<String, Vec<u8>>, String> + 'a;

/// Works out what the files of `listing` are. `probe` reads the given files' first bytes
/// (scripts, to tell the games apart); `title` names the mod when its source's name does not.
fn inspect_listing(
    source_path: &Path,
    listing: SourceListing,
    probe: &mut Probe<'_>,
    title: Option<&str>,
    prepared_games: [bool; 2],
) -> Result<(ModInspection, SourceListing), String> {
    if listing.files.is_empty() {
        return Err("This archive or folder is empty.".to_string());
    }
    let mut left_out = program_files(&listing.files)?;
    let mut warnings = Vec::new();
    if !left_out.is_empty() {
        warnings.push(format!(
            "Left out {} program file{}: Battlefront Eternal never runs programs from a mod.",
            left_out.len(), if left_out.len() == 1 { "" } else { "s" }
        ));
    }

    // Filter before finding add-ons, game markers and probes. An optional addme.script
    // may be a substitute for the main script, and its data may be in a different tree.
    let optional = bundled_options(&listing.files);
    if !optional.is_empty() {
        let branches: BTreeSet<_> = optional.values().copied().collect();
        let names = branches.into_iter().map(|path| format!("\"{path}\"")).collect::<Vec<_>>().join(", ");
        // An explicit options manifest may need these files for the player's choices.
        let declared = listing.files.iter().any(|f| {
            !optional.contains_key(f.rel_path.as_str())
                && file_name(&f.rel_path).eq_ignore_ascii_case(crate::mods::options::OPTIONS_MANIFEST)
        });
        if declared {
            warnings.push(format!("Optional files in {names} are kept for the mod's settings and left out of automatic discovery."));
        } else {
            left_out.extend(optional.keys().copied().filter(|path| !is_program(path)).map(str::to_string));
            warnings.push(format!("Only the main mod is installed. Files in {names} are marked optional and skipped."));
        }
    }
    let left_out_set: BTreeSet<&str> = left_out.iter().map(String::as_str).collect();
    let files = || listing.files.iter().filter(|f| {
        !left_out_set.contains(f.rel_path.as_str()) && !optional.contains_key(f.rel_path.as_str())
    });

    // Folders below which the games read files: every `_lvl_pc` directory, by its
    // path as spelled in the source.
    let lvl_pc_roots = lvl_pc_roots_of(files());
    let mut addme_scripts = Vec::new();
    let mut nested = Vec::new();
    for entry in files() {
        let lower = entry.rel_path.to_ascii_lowercase();
        if file_name(&lower) == "addme.script" {
            addme_scripts.push(entry.rel_path.clone());
        }
        if NESTED_ARCHIVES.contains(&extension(file_name(&lower))) {
            nested.push(file_name(&entry.rel_path).to_string());
        }
    }

    // A script without a data tree can accompany a patch. Keep the surrounding
    // replacement archives available to the mission-list reader.
    let mut scripts_without_data = Vec::new();
    let mut addon_dirs: Vec<String> = Vec::new();
    let mut data_addons: Vec<String> = Vec::new();
    let mut addon_roots: BTreeSet<String> = BTreeSet::new();
    for script in &addme_scripts {
        let dir = parent_dir(script);
        let shown = if dir.is_empty() { ".".to_string() } else { dir.to_string() };
        let prefix = if dir.is_empty() { String::new() } else { format!("{}/", dir.to_ascii_lowercase()) };
        if let Some(root) = lvl_pc_roots.iter().find(|root| addon_root_of(&prefix, root)) {
            data_addons.push(shown.clone());
            addon_roots.insert(root.clone());
        } else {
            scripts_without_data.push(script);
        }
        addon_dirs.push(shown);
    }
    addon_dirs.sort();
    let in_addon = |lower: &str| {
        data_addons.iter().any(|dir| dir == "." || below(lower, &dir.to_ascii_lowercase()).is_some())
    };

    // Replacements: files below a `_lvl_pc` root outside the add-ons, a bare replacement tree
    // (or a map's own folder), or a loose archive the games read; by the folder they sit in.
    let mut shader_patch = false;
    let mut groups: BTreeMap<String, RootFiles> = BTreeMap::new();
    let mut notes: BTreeSet<String> = BTreeSet::new();
    let (mut swbf1_marks, mut swbf2_marks) = (0u32, 0u32);
    let mut probes: Vec<String> = addme_scripts.clone();
    let mut looks = false;
    for entry in files() {
        let lower = entry.rel_path.to_ascii_lowercase();
        if file_name(&lower) == SHADER_PATCH_SETTINGS {
            shader_patch = true;
            looks = true;
        } else if extension(file_name(&lower)) == "spfx" {
            looks = true;
        }
        if is_document(&lower) || in_shader_patch_data(&lower) {
            continue;
        }
        let (root, rel, under_lvl_pc) = replacement_place(&entry.rel_path, &lvl_pc_roots);
        if under_lvl_pc {
            swbf2_marks += u32::from(swbf2_only(&rel));
            swbf1_marks += u32::from(swbf1_only(&rel));
        }
        let leaf = file_name(&lower);
        if (leaf == "mission.lvl" || user_script_slot(leaf).is_some()) && probes.len() < 32 {
            probes.push(entry.rel_path.clone());
        }
        if in_addon(&lower) {
            continue;
        }
        if rel.starts_with("side/skinchanger/") && rel.ends_with(".texture") {
            notes.insert("Battlefront Eternal keeps standalone Skinchanger .texture files with the mod source but cannot apply them to vehicles.".into());
        }
        if let Some(rep) = classify_replacement(&rel) {
            let group = groups.entry(root).or_insert_with(|| RootFiles { lvl_pc: under_lvl_pc, targets: BTreeMap::new(), files: 0 });
            group.files += 1;
            group.targets.entry(rep.target.clone()).or_insert(rep);
        }
    }
    // One set of the files is used, never a mix of copies.
    let (kept, aside) = choose_roots(&groups);
    let mut replaces: BTreeMap<String, ModReplacement> = BTreeMap::new();
    let mut winners = BTreeMap::new();
    for root in &kept {
        for (target, rep) in &groups[root].targets {
            let winner = winners.entry(target).or_insert(root);
            if *winner != root && warnings.len() < 20 {
                warnings.push(format!("Used {target} from {} over {} in package order.", shown_root(winner), shown_root(root)));
            }
            replaces.entry(target.clone()).or_insert_with(|| rep.clone());
        }
    }
    if !aside.is_empty() {
        let names: Vec<String> = aside.iter().map(|root| shown_root(root)).collect();
        let main = kept.first().map_or_else(|| "one set".to_string(), |root| shown_root(root));
        warnings.push(format!(
            "Used the files in {main}. Not used: {}, another copy of the same files (an optional, alternative or backup \
             set). To use one of those instead, unpack the archive and add that folder on its own.",
            names.join(", ")
        ));
    }
    let aside_set: BTreeSet<&String> = aside.iter().collect();
    let mut data_roots: BTreeSet<String> =
        lvl_pc_roots.difference(&addon_roots).filter(|root| !aside_set.contains(root)).cloned().collect();
    data_roots.extend(kept.iter().map(|root| if root.is_empty() { ".".to_string() } else { root.clone() }));
    if replaces.contains_key("shell.lvl") {
        notes.insert(SHELL_NOTE.to_string());
    }
    if replaces.contains_key("inshell.lvl") {
        notes.insert("Battlefront Eternal draws its own menus and skips custom screens from inshell.lvl.".to_string());
    }
    if !replaces.contains_key("shell.lvl") {
        for script in scripts_without_data {
            warnings.push(format!(
                "Kept {script} with the mod. Without its own game data this script cannot be prepared as a separate add-on."
            ));
        }
    }
    // A look of its own (the Shader Patch, or its presets) is a mod too: kept for the look
    // it gives, with nothing to prepare.
    let look_only = addon_dirs.is_empty() && replaces.is_empty() && looks;
    if shader_patch {
        notes.insert(SHADER_PATCH_NOTE.to_string());
    } else if look_only {
        notes.insert(PRESETS_NOTE.to_string());
    }
    if addon_dirs.is_empty() && replaces.is_empty() && !looks {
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
    if look_only {
        kinds.insert(ModKind::Interface);
    }
    // The Shader Patch is made for the 2005 game.
    swbf2_marks += u32::from(looks);

    // Which game: the compiled scripts decide (PROVEN on both games' files: the
    // 2004 game's chunks start `ESC Lua 0x40`, the 2005 game's `ESC Lua 0x50`).
    if swbf1_marks == swbf2_marks && addme_scripts.is_empty() {
        // Its layout does not say: its smallest game archives may hold compiled scripts too
        // (read in the same pass as the others).
        let mut small: Vec<&SourceFileEntry> = files()
            .filter(|f| {
                let lower = f.rel_path.to_ascii_lowercase();
                extension(file_name(&lower)) == "lvl"
                    && f.size_bytes <= f64::from(MAX_PROBE_BYTES)
                    && !probes.contains(&f.rel_path)
            })
            .collect();
        small.sort_by(|a, b| a.size_bytes.total_cmp(&b.size_bytes));
        probes.extend(small.iter().take(16).map(|f| f.rel_path.clone()));
    }
    let probed = probe(&probes)?;
    let (mut lua1, mut lua2) = (0u32, 0u32);
    for bytes in probed.values() {
        match lua_family(bytes) {
            Some(GameFamily::Swbf1) => lua1 += 1,
            Some(GameFamily::Swbf2) => lua2 += 1,
            None => {}
        }
    }
    let mut game_unknown = false;
    let game = if lua2 > 0 && lua1 == 0 {
        GameFamily::Swbf2
    } else if lua1 > 0 && lua2 == 0 {
        GameFamily::Swbf1
    } else if swbf2_marks > swbf1_marks {
        GameFamily::Swbf2
    } else if swbf1_marks > swbf2_marks {
        GameFamily::Swbf1
    } else if let Some(hint) = name_hint(source_path)
        .or_else(|| title.and_then(|t| name_hint(Path::new(t))))
        .or_else(|| bundled_archive_game(source_path))
    {
        hint
    } else {
        // The player says which game it is for; until then, the game that is prepared.
        game_unknown = true;
        warnings.push(GAME_UNKNOWN_NOTE.to_string());
        if prepared_games == [true, false] {
            GameFamily::Swbf1
        } else {
            GameFamily::Swbf2
        }
    };

    let replaces: Vec<ModReplacement> = replaces.into_values().collect();
    let kinds: Vec<ModKind> = kinds.into_iter().collect();
    let impact = classify_impact(&kinds, &replaces, !addon_dirs.is_empty());
    let suggested_name = match title {
        Some(title) if !title.trim().is_empty() => title.trim().chars().take(80).collect(),
        _ => display_name(source_path, &addon_dirs),
    };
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
        game_unknown,
        left_out,
        parts: Vec::new(),
        release: None,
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
        SourceFormat::Installer => "installer program",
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

        let shell = [ModReplacement { kind: ModKind::Interface, target: "shell.lvl".into() }];
        assert!(has_preparable_replacements(&shell, GameFamily::Swbf2));
        assert!(has_preparable_replacements(&shell, GameFamily::Swbf1));
        let menu_only = [ModReplacement { kind: ModKind::Interface, target: "inshell.lvl".into() }];
        assert!(!has_preparable_replacements(&menu_only, GameFamily::Swbf2));
        assert!(has_preparable_replacements(&[loose_side], GameFamily::Swbf2));
    }

    #[test]
    fn layout_markers_tell_the_games_apart() {
        assert!(swbf2_only("ingame.lvl"));
        assert!(swbf2_only("fpm/all/alleng.lvl"));
        assert!(!swbf2_only("fpm/all/allfalcon.lvl"), "both games have an fpm folder");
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
