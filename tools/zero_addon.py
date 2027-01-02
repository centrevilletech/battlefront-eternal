"""Add-ons: maps installed beside the game in GameData/AddOn/<name>/, as the
Steam copy installs Jabba's Palace (AddOn/Tat3). docs/formats.md has the
layout.

An add-on folder holds addme.script, a compiled Lua chunk the game runs at
startup, and Data/_LVL_PC laid out like the game's own. The script appends
the add-on's maps to the shell's lists (sp_missionselect_listbox_contents
and mp_missionselect_listbox_contents, entries like the stock missionlist's)
and registers their missions (AddDownloadableContent). Data/_LVL_PC holds
mission.lvl (its missions), core.lvl (the localization, its own strings
added), Shell/<language>/shell.lvl (its flyover's movie config),
Movies/*.mvs, the world in a planet folder, Side/<side>.lvl for armies of
its own and sound/<planet>.lvl. Its mission scripts name their own files
with "dc:" before them ("dc:TAT\\tat3.lvl", "dc:sound\\tat.lvl;tat3cw")
and the game's without ("SIDE\\all.lvl", the era's music in
"sound\\tat.lvl"). Names match without regard to case, as the game's
loader does on Windows (Tat3 spells them _lvl_pc and Side).

The tools read the installation through the functions here, so an add-on
is found, cataloged and extracted like the stock maps, whatever its name.
An add-on whose own files can't be read (tools/prepare.py checks each one
before a run) is left out of the run: BFE_SKIP_ADDONS names it, and then
none of the functions here returns it or anything of its.

A mod's preparation (tools/zero_mod2.py, docs/mods-internals.md) names the mod's own
add-on folders, which live beside the prepared library and never in the
game's folder, in BFE_MOD_ADDONS. They are add-ons like the installed ones,
a "dc:" path with no add-on given is looked for in them, and the armies its
missions read with "dc:" (BFE_MOD_SIDES) are its own before the game's.
"""

import json
import os
import re
import struct
from collections import namedtuple
from pathlib import Path

import zero_family
import zero_language
from zero_locl import localization as archive_localization
from zero_lua import calls, getn, global_tables, load, mission_scripts
from zero_paths import GAME, child, install_dir, resolve

AddOn = namedtuple("AddOn", "name folder root script")
# The shell's lists of maps an addme script appends to: Instant Action's
# (and the singleplayer screens'), and multiplayer's.
LISTS = ("sp_missionselect_listbox_contents", "mp_missionselect_listbox_contents")


def skipped():
    """The add-ons this run leaves out (BFE_SKIP_ADDONS: their names, lower
    case, separated by commas)."""
    return {name.strip().lower() for name in os.environ.get("BFE_SKIP_ADDONS", "").split(",") if name.strip()}


# A mod's add-on folders (separated by os.pathsep), the armies its missions read from them, and
# the folder holding the archives under their per-add-on side names.
MOD_ADDONS = "BFE_MOD_ADDONS"
MOD_SIDES = "BFE_MOD_SIDES"
MOD_SIDE_DIR = "BFE_MOD_SIDE_DIR"
MOD_REPLACES = "BFE_MOD_REPLACES"
# A JSON file naming, for each of a mod's 2005 maps, the world archives its missions read in the order they
# read them (the first is the map's own world, the others are loaded beside it), the sky archive and the
# mission.lvl that holds them: {map: {"worlds": [{"read", "path", "key"}], "sky": {"read", "path"}, "mission"}}.
MOD_WORLDS = "BFE_MOD_WORLDS"
_MOD_WORLDS = {}


def mod_worlds():
    """The world plan of a mod's 2005 maps (MOD_WORLDS), {} outside a mod run or without one."""
    raw = os.environ.get(MOD_WORLDS, "").strip()
    if not raw:
        return {}
    if raw not in _MOD_WORLDS:
        try:
            data = json.loads(Path(raw).read_bytes())
        except (OSError, ValueError):
            data = {}
        _MOD_WORLDS[raw] = data if isinstance(data, dict) else {}
    return _MOD_WORLDS[raw]


def mod_world(map_id):
    """One map's entry of mod_worlds(), or None."""
    entry = mod_worlds().get(str(map_id).lower())
    return entry if isinstance(entry, dict) and entry.get("worlds") else None


# A path from the game's data folder into an installed add-on's, as some missions spell their own files.
_REL_ADDON_RE = re.compile(r"^(?:\.\./)+addon/([^/]+)/data/_lvl_pc/(.+)$", re.IGNORECASE)


def addon_owner(name):
    """A single map installed at the import root has lost its original
    folder name. Resolve its self-references locally without putting the
    install id into the side names shared by client and server."""
    raw = os.environ.get(MOD_ADDONS, "")
    if raw and os.pathsep not in raw and Path(raw).name == "source":
        return "source"
    return name.lower()


def normalize_addon_path(path):
    """Normalize a mission ReadDataFile path: turns `../../addon/<name>/data/_lvl_pc/<rest>`
    into `("dc:" + rest, <name>.lower())` and `dc:<rest>` into `("dc:" + rest, None)`.
    The one reading of both spellings (zero_mission2.read_spelling compares reads with it)."""
    raw = str(path).replace("\\", "/")
    match = _REL_ADDON_RE.match(raw)
    if match:
        return "dc:" + match.group(2), addon_owner(match.group(1))
    if raw[:3].lower() == "dc:":
        return "dc:" + raw[3:], None
    return raw, None


def library_classes(side, base=None):
    """The exact class names a replacement keeps, in the order used by extraction and its checkpoint."""
    if base is None:
        base = os.environ.get("BFE_BASE_CONTENT", "").strip()
    if not base:
        return []
    try:
        units = json.loads((Path(base) / "sides" / side / "units.json").read_bytes())["units"]
    except (OSError, ValueError, KeyError, TypeError):
        return []
    return sorted(units) if isinstance(units, dict) else []


def is_mod_run():
    """Whether this run is preparing a mod (add-on maps, replacements, or both)."""
    return bool(mod_add_ons() or os.environ.get(MOD_REPLACES, "").strip())


def mod_add_ons():
    """The mod's own add-on folders (BFE_MOD_ADDONS) in the order named: those with addme.script and
    their game files beside it."""
    prof = zero_family.profile()
    found = []
    for raw in os.environ.get(MOD_ADDONS, "").split(os.pathsep):
        if not raw.strip():
            continue
        entry = Path(raw)
        script, root = child(entry, prof.addon_script), child(entry, *prof.addon_data_subpath)
        # The installer accepts both Data/_LVL_PC and a bare _LVL_PC.
        root = root or child(entry, "_lvl_pc")
        if script and root:
            found.append(AddOn(entry.name.lower(), entry, root, script))
    return found


def mod_sides():
    """The armies a mod's missions read with "dc:" (BFE_MOD_SIDES, lower case, separated by commas)."""
    return {name.strip().lower() for name in os.environ.get(MOD_SIDES, "").split(",") if name.strip()}


def add_ons(game=GAME, everything=False):
    """The installed add-ons in name order: (name, folder, its Data/_LVL_PC,
    its addme.script). game is the stock Data/_LVL_PC; the add-ons are in
    GameData/AddOn beside it. A folder without addme.script or Data/_LVL_PC
    isn't one: the game skips it. Those the run leaves out (skipped) are
    not returned unless everything is asked for."""
    prof = zero_family.profile()
    found = []
    folder = child(install_dir(game), prof.addon_dir)
    try:
        entries = sorted((entry for entry in folder.iterdir() if entry.is_dir()), key=lambda p: p.name.lower()) if folder else []
    except OSError:
        entries = []
    left_out = set() if everything else skipped()
    for entry in entries:
        script, root = child(entry, prof.addon_script), child(entry, *prof.addon_data_subpath)
        if script and root and entry.name.lower() not in left_out:
            found.append(AddOn(entry.name.lower(), entry, root, script))
    return found + mod_add_ons()


def data_file(path, root=None, game=GAME):
    """The file a mission script names: "dc:..." or "../../addon/<name>/data/_lvl_pc/..."
    in its add-on's folder (root, the add-on's Data/_LVL_PC), anything else in the game's; a
    ";sublevel" dropped. None when it isn't there."""
    path = path.split(";", 1)[0]
    norm, explicit_addon = normalize_addon_path(path)
    base = game
    if norm[:3].lower() == "dc:":
        norm, base = norm[3:], root
    parts = [part for part in norm.replace("\\", "/").split("/") if part]
    if explicit_addon and parts:
        for add_on in add_ons(game):
            if add_on.name == explicit_addon:
                found = child(add_on.root, *parts)
                if found:
                    return found
    if base is None and parts:
        # A mod's mission names its own files without saying whose: its add-ons'.
        found = (child(add_on.root, *parts) for add_on in mod_add_ons())
        return next((path for path in found if path), None)
    return child(base, *parts) if base is not None and parts else None


def map_archive(name, game=GAME):
    """A map's world, <PLANET>/<map>.lvl: in a mod's run the first world its plan names (mod_world), else
    the game's (bes2 is BES/bes2.lvl), else an add-on's (Jabba's Palace is TAT/tat3.lvl in AddOn/Tat3, or
    a single world archive under <addon>/<map[:3]>/), else the world the map's own battles read, whatever
    its name. The game's path when none has it, for the message."""
    prof = zero_family.profile()
    # In a mod's run, the world its missions read, whatever its name (an add-on map fought in one of the
    # game's worlds, or in a world of its own named for another map).
    planned = mod_world(name)
    if planned:
        return Path(planned["worlds"][0]["path"])
    stock = Path(game) / prof.planet_folder(name) / f"{name}.lvl"
    if stock.exists():
        return stock
    found_stock = child(game, name[:3], f"{name}.lvl")
    if found_stock and found_stock.is_file():
        return found_stock
    for add_on in add_ons(game):
        found = child(add_on.root, name[:3], f"{name}.lvl")
        if found:
            return found
    for add_on in add_ons(game):
        if add_on.name != name.lower():
            continue
        folder = child(add_on.root, name[:3])
        if folder and folder.is_dir():
            lvls = sorted(p for p in folder.iterdir() if p.is_file() and p.suffix.lower() == ".lvl")
            if len(lvls) == 1:
                return lvls[0]
    return battle_world(name, game) or stock


def is_sound_request(raw_path):
    """An add-on can keep a bank in a numbered folder or a level's own Sound folder."""
    norm, _ = normalize_addon_path(raw_path.split(";", 1)[0])
    path = norm.lower()
    if not path.startswith("dc:"):
        return path.startswith("sound/")
    parts = [part for part in path[3:].split("/") if part]
    return len(parts) >= 2 and re.fullmatch(r"sound[0-9]*", parts[-2]) is not None


def world_read(chunk):
    """The world a mission script reads: its last ReadDataFile of
    <folder>\\<file>.lvl outside SIDE and sound ("GEO\\geo1.lvl",
    "dc:TAT\\tat3.lvl"); None without one."""
    world = None
    for call, args in calls(load(chunk)):
        if call != "ReadDataFile" or not args or not isinstance(args[0], str):
            continue
        path = args[0].split(";", 1)[0]
        parts = [part for part in (path[3:] if path[:3].lower() == "dc:" else path).replace("/", "\\").split("\\") if part]
        if len(parts) == 2 and parts[0].lower() != "side" and not is_sound_request(path) and parts[1].lower().endswith(".lvl"):
            world = path
    return world


def battle_world(name, game=GAME):
    """The world archive a map's battles read (its regular ones first, then
    the campaign's), found as data_file finds it; None when no battle names
    one that is there."""
    if zero_family.is_swbf2():
        return None
    found = missions(game)
    battles = sorted((m for m in found if re.fullmatch(zero_family.profile().mission_pattern(name.lower()), m.lower())),
                     key=lambda m: (m.lower().endswith("_h"), m))
    for mission in battles:
        try:
            world = world_read(found[mission])
        except (ValueError, IndexError, struct.error):
            continue
        path = world and data_file(world, mission_root(mission, game), game)
        if path and path.is_file():
            return path
    return None


def readable_archive(path, game=GAME):
    """Avoid opening a damaged optional archive again in each mod extractor."""
    if not path or not path.is_file():
        return False
    if os.environ.get(MOD_ADDONS):
        from prepare_check import archive_problem
        return archive_problem(path, game) is None
    return True


def side_archive(side, game=GAME):
    """A side's archive, SIDE/<side>.lvl: a per-add-on side in BFE_MOD_SIDE_DIR,
    else the mod add-on's own army, else the game's, else an installed add-on's own army."""
    prof = zero_family.profile()
    joined = os.environ.get(MOD_SIDE_DIR, "").strip()
    if joined and (Path(joined) / f"{side.lower()}.lvl").is_file():
        return Path(joined) / f"{side.lower()}.lvl"
    if side.lower() in mod_sides():
        for add_on in mod_add_ons():
            found = child(add_on.root, prof.side_dir, f"{side}.lvl")
            if found:
                return found
    stock = Path(game) / prof.side_dir / f"{side}.lvl"
    if stock.exists():
        return stock
    found_stock = child(game, prof.side_dir, f"{side}.lvl")
    if found_stock and found_stock.is_file():
        return found_stock
    for add_on in add_ons(game):
        found = child(add_on.root, prof.side_dir, f"{side}.lvl")
        if found:
            return found
    return stock


def mission_files(game=GAME):
    """Each mission.lvl with the folder its "dc:" paths are in: the game's
    (None), then each add-on's."""
    files = [(resolve(game, "mission.lvl"), None)]
    files += [(child(add_on.root, "mission.lvl"), add_on.root) for add_on in add_ons(game)]
    return [(path, root) for path, root in files if path and path.exists()]


def mission_packages(game):
    for path, root in mission_files(game):
        try:
            scripts = mission_scripts(path.read_bytes())
        except (OSError, ValueError, IndexError, struct.error) as error:
            if root is None:
                raise
            print(f"Skipping unreadable add-on mission archive {path}: {error}")
            continue
        yield scripts, root


def missions(game=GAME):
    """Every mission script, name -> compiled chunk: mission.lvl's in file
    order, then each add-on's (Jabba's Palace's tat3a and tat3c). A name
    the game's has keeps the game's."""
    found = {}
    for scripts, _ in mission_packages(game):
        for name, chunk in scripts.items():
            found.setdefault(name, chunk)
    return found


def mission_root(mission, game=GAME):
    """The add-on folder whose mission.lvl holds a mission (where its "dc:"
    paths are), or None for the game's own."""
    for scripts, root in mission_packages(game):
        if mission in scripts:
            return root
    return None


def localization(game=GAME, language=None, *, first=False, side_strings=None):
    """The game's text (core.lvl's Locl) with what each add-on's core.lvl
    adds: Jabba's Palace's command post names and objectives
    (level.tat3.*). A key the game's has keeps the game's text. In English
    where the game's core.lvl has it (tools/zero_language.py text), and
    every archive in the same language. If requested, collect the side
    owner's nonblank names separately, without replacing global keys."""
    table = {}
    stock = resolve(game, "core.lvl")
    owner = os.environ.get("BFE_MOD_SIDE_OWNER")
    for name, path in [(None, stock)] + [(a.name, child(a.root, "core.lvl")) for a in add_ons(game)]:
        if path and path.exists() and (path == stock or readable_archive(path, game)):
            data = path.read_bytes()
            language = language or zero_language.text(data, game)
            for key, text in archive_localization(data, language, first=first).items():
                table.setdefault(key, text)
                if side_strings is not None and owner and name == owner and text.strip():
                    side_strings[key] = text
    return table


def add_on_maps(add_on, key=LISTS[0]):
    """The entries one add-on's addme script appends to one of the shell's
    lists (listed_maps); raises when the script can't be read."""
    out = []
    for chunk in mission_scripts(add_on.script.read_bytes()).values():
        found = global_tables(load(chunk), env={name: {} for name in LISTS}, builtins={"getn": getn})
        for item in found.get(key) or []:
            if not isinstance(item, dict) or not isinstance(item.get("mapluafile"), str):
                continue
            entry = {**item, "addOn": add_on.name}
            # Numbered battles can read different world archives for the same
            # map and era. Give each its own map, keeping its mission's name.
            if zero_family.is_swbf2():
                out.append(entry)
                continue
            variants = [k[5:] for k, v in item.items() if v and re.fullmatch(r"side_[rcai][0-9]+", k)]
            if not variants or any(item.get("side_" + letter) for letter in "rcai"):
                out.append(entry)
            for variant in variants:
                row = {k: v for k, v in entry.items() if not k.startswith("side_")}
                row["mapluafile"] += "_" + variant
                row["side_" + variant[0]] = 1
                row["variant"] = variant
                out.append(row)
    return out


def listed_maps(game=GAME, key=LISTS[0]):
    """The entries the add-ons' addme scripts append to one of the shell's
    lists, in add-on order: the stock missionlist's fields (mapluafile,
    showstr, side_<letter>) and the add-on's name ("addOn"). Each script
    runs against empty lists, with getn, as the shell runs it."""
    out = []
    for add_on in add_ons(game):
        try:
            out += add_on_maps(add_on, key)
        except (OSError, ValueError, IndexError, struct.error):
            print(f"  add-on {add_on.name}: addme.script unreadable", flush=True)
    return out


def movie_archives(game=GAME):
    """Each add-on's movies (its maps' Instant Action flyovers) with the
    movie config naming them: [(Movies/<name>.mvs, Shell/<language>/shell.lvl
    or None)], the language chosen as the game's is, among the add-on's own
    (tools/zero_language.py)."""
    found = []
    for add_on in add_ons(game):
        movies = child(add_on.root, "Movies")
        shell = zero_language.archive(child(add_on.root, "Shell"), "shell.lvl")
        for path in sorted(movies.iterdir()) if movies and movies.is_dir() else []:
            if path.suffix.lower() == ".mvs":
                found.append((path, shell))
    return found


def source_name(path, game=GAME):
    """An archive's path as outputs record it: under the game's
    Data/_LVL_PC ("TAT/tat2.lvl"), else under GameData
    ("AddOn/Tat3/Data/_lvl_pc/TAT/tat3.lvl"), else its name. The shared
    archive, in the folder of the copy's language, by one name in every
    copy ("Common/ENG/common.lvl"; tools/zero_language.py recorded)."""
    if Path(path) == zero_language.common_archive(game):
        return zero_language.recorded(path)
    for base in dict.fromkeys((Path(game), install_dir(game))):
        try:
            return Path(path).relative_to(base).as_posix()
        except ValueError:
            pass
    return Path(path).name
