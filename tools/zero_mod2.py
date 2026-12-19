"""A mod's add-on maps and replacements for the 2005 game, prepared beside the library (docs/mods-internals.md).

Run as `prepare.py --mod` with BFE_MOD_ADDONS naming the mod's add-on folders
and/or BFE_MOD_REPLACES naming a JSON map of normalized replacement targets to
source files, BFE_CONTENT_DIR the mod's own prepared folder and BFE_BASE_CONTENT
the game's prepared 2005 library (read, never written). BFE_GAME_DIR is the game,
as for the game's own preparation.

For add-on maps, the run lists the missions each add-on's addme script offers, as
the game's shell runs it (tools/zero_addon.py, the recorder's `addon` command),
keeps those its own mission.lvl holds and declares, records each mission's setup
from that mission.lvl, and runs the game's own map, effects and army steps for
them into the mod's folder.

For replacement mods, the run builds a temporary virtual `GameData` tree that
overlays the mod's replacement archives onto the game's files (never touching the
game or the library), prepares only the affected parts (armies, first-person
arms, common/HUD, loading screens, worlds, scripts, sounds, extra localization
archives), drops files byte-identical to the library, and for pure replacement
mods prunes shared JSON manifests down to their deltas so ordered overlays
compose cleanly. Finished steps are kept in `.prepare-mod.json`, so a stopped
run goes on where it was.

With BFE_MOD_SHADER_PATCH naming the Shader Patch settings a mod ships (`shader
patch.yml`), the effects they turn on are written as the mod's post effects
(tools/zero_post_effects.py, common/post-effects.json); the patch itself is
never run.
"""

import hashlib
import json
import mmap
import os
import re
import tempfile
import threading
import time
from pathlib import Path

import zero_addon
import zero_mod_skins
import zero_mod_sound
from zero_family import SWBF2, read_addon_listing, read_mission_manifest, read_script_globals
from zero_family import profile as zero_family_profile
from zero_locl import languages as locl_languages
from zero_mission2 import (LIST_GLOBALS, MISSION_LIST, PREPARED_VERSION, SKY_ARCHIVE, list_missions,
                           listed_missions, mission_archive, mission_assets, read_mission_list_tables,
                           with_extended_tables)
from zero_mod_options import (
    OPTIONS_DIR,
    OPTIONS_RECEIPT,
    default_hud_archive,
    load_options_spec,
    option_owned_targets,
    options_stamp,
    prepare_mod_options,
    write_hud_with_fallback,
)
from zero_mod_replace import (build_virtual_game, extra_string_archives, extract_replaced_streams,
                              find_interface_addon_dir, is_user_script_target, load_replaces, merge_extra_strings,
                              no_effect_notes, overlay_inventory, prune_manifest_deltas, sound_affected_maps,
                              user_script_has_effect, write_interface_scripts_config, write_user_scripts)
from zero_paths import GAME, PUBLIC, child, resolve
from zero_retry import replace, rmtree

RECEIPT = ".prepare-mod.json"
# 2: untextured surfaces get a white stand-in (extract_swbf2.UNTEXTURED); 3: a soldier rooted at
# another dummy gets its root named DummyRoot (extract_swbf2._soldier_root_named);
# 4: replacement mod preparation, manifest deltas, overlayFiles and replacedBanks; 5 was taken by two
# changes at once, so 6 names both: the worlds an add-on map's missions read, whatever their names
# (world_plans), and a replaced space sky prepares the space maps again; and v1.3 extra eras/modes/missions,
# scoped per-addon sides, companion interface HUD/audio config.
# 7 includes missions offered by a replacement shell and the add-on's era and mode labels.
RECEIPT_VERSION = 8
# The Shader Patch settings a mod ships, and the post effects prepared from them.
SHADER_PATCH = "BFE_MOD_SHADER_PATCH"
MOD_NAME = "BFE_MOD_NAME"
POST_EFFECTS = "common/post-effects.json"
ADDON_LISTS = LIST_GLOBALS[:2]
NON_WORLD_DIRS = frozenset({"side", "sound", "load", "movies", "fpm", "common", "shell"})


def base_library():
    raw = os.environ.get("BFE_BASE_CONTENT", "").strip()
    if not raw:
        raise ValueError("BFE_BASE_CONTENT does not name the prepared library")
    return Path(raw)


def library_units(base, side):
    """The classes the library's prepared army holds (lower case); empty when it has none."""
    try:
        units = json.loads((base / "sides" / side / "units.json").read_bytes()).get("units")
    except (OSError, ValueError, AttributeError):
        return set()
    return {name.lower() for name in units} if isinstance(units, dict) else set()


def clean_unit_name(name):
    """Normalize a requested side class/package name for subprocess flags (strips stray NUL bytes)."""
    if not isinstance(name, str):
        return ""
    return name.replace("\0", "").strip().lower()


def library_requested_units(base, side):
    """Ordered unique unit and package names the library prepared for `side`. A class the library's
    run took from a requested package (its record names the `package`) is left to that package, so
    the mod's run takes it from the package again and records it: a mission asks for the package."""
    try:
        doc = json.loads((base / "sides" / side / "units.json").read_bytes())
    except (OSError, ValueError):
        return []
    if not isinstance(doc, dict):
        return []
    units = doc.get("units") if isinstance(doc.get("units"), dict) else {}
    via_package = {name.lower() for name, unit in units.items()
                   if isinstance(name, str) and isinstance(unit, dict) and unit.get("package")}
    found = []
    for name in [*(doc.get("requested") or []), *units]:
        if isinstance(name, str) and name.lower() not in found and name.lower() not in via_package:
            found.append(name.lower())
    return found


def unread_sides(replaced, base, *needed):
    """The replaced armies no battle reads: none the library prepared for the game's missions and none
    a mission this run records names (an alternative copy a mod's own tool swaps in, a menu army).
    Preparing one would write files nothing loads."""
    return sorted(side for side in replaced
                  if not library_requested_units(base, side) and not any(side in names for names in needed))


def all_library_sides(base):
    """All sides prepared in `base`, mapped to their known unit names."""
    sides_dir = base / "sides"
    if not sides_dir.is_dir():
        return {}
    found = {}
    for path in sorted(sides_dir.glob("*/units.json")):
        side = path.parent.name.lower()
        units = sorted(library_units(base, side))
        if units:
            found[side] = units
    return found


def classify_replaces(replaces, interface_addon=None):
    """Group normalized 2005 replacement targets by the preparation steps they trigger."""
    sides = set()
    fpm_sides = set()
    worlds = set()
    common = False
    hud = False
    loading = False
    firstperson = False
    mission_lvl = False
    shell_lvl = False
    sound = False
    sound_archives = False
    user_scripts = []

    for target, path in sorted(replaces.items()):
        parts = target.split("/")
        if len(parts) == 2 and parts[0] == "side" and parts[1].endswith(".lvl"):
            sides.add(parts[1][:-4])
            firstperson = True
        elif parts[0] == "fpm":
            firstperson = True
            if len(parts) >= 3:
                fpm_sides.add(parts[1])
        elif target in ("common.lvl", "core.lvl", "ingame.lvl"):
            common = True
            hud = True
            if target in ("common.lvl", "ingame.lvl"):
                firstperson = True
            if target == "core.lvl":
                loading = True
                sound = True
        elif parts[0] == "load" and target.endswith(".lvl"):
            loading = True
        elif target == "mission.lvl":
            mission_lvl = True
        elif target == "shell.lvl":
            shell_lvl = True
        elif is_user_script_target(target):
            src = Path(path)
            if not src.is_file() or user_script_has_effect(src):
                user_scripts.append(target)
        elif parts[0] == "sound":
            sound = True
            if target.endswith(".lvl"):
                sound_archives = True
        elif len(parts) == 2 and parts[0] not in NON_WORLD_DIRS and parts[1].endswith(".lvl"):
            worlds.add(parts[1][:-4])

    tat_music_fix = bool(interface_addon and child(Path(interface_addon), "_LVL_PREMUNGE", "TatMusicFix.lvl"))
    return {
        "sides": sorted(sides),
        "fpm_sides": sorted(fpm_sides),
        "worlds": sorted(worlds),
        "common": common,
        "hud": hud,
        "loading": loading,
        "firstperson": firstperson,
        "mission_lvl": mission_lvl,
        "shell_lvl": shell_lvl,
        "sound": sound,
        "sound_archives": sound_archives,
        "tat_music_fix": tat_music_fix,
        "user_scripts": user_scripts,
        "extra_strings": [t for t, _ in extra_string_archives(replaces, interface_addon=interface_addon)],
    }


def changed_stock_maps(stock_lvl_pc, mod_lvl_pc, stock_listed):
    """Stock maps whose mission scripts in `mission.lvl` differ from the stock game."""
    from zero_scripts2 import script_index
    stock_path = resolve(stock_lvl_pc, "mission.lvl")
    mod_path = resolve(mod_lvl_pc, "mission.lvl")
    if not (stock_path.is_file() and mod_path.is_file()):
        return []
    stock_scripts = script_index(stock_path.read_bytes())
    mod_scripts = script_index(mod_path.read_bytes())
    changed = {name for name, chunk in mod_scripts.items() if stock_scripts.get(name) != chunk}
    return sorted({row["map"] for row in stock_listed if row["script"] in changed})


def addon_missions(add_on, tables, stock_maps=(), stock_scripts=()):
    """The missions one add-on offers: list_missions rows for the entries its addme script appends,
    those its mission.lvl holds and (when it declares any) declares with AddDownloadableContent, and
    the reasons the others are left out. Add-ons that add eras or modes to stock maps are kept."""
    from zero_scripts2 import script_index
    listing = read_addon_listing(add_on.script)
    lists = listing["lists"]
    declared = set()
    for call in (listing.get("calls") or {}).get("calls") or []:
        args = call.get("args") or []
        if call.get("name") == "AddDownloadableContent" and len(args) >= 2 and isinstance(args[1], str):
            declared.add(args[1].lower())
    archive = child(add_on.root, "mission.lvl")
    held = script_index(archive.read_bytes()) if archive else {}
    rows, problems = [], []
    # Some add-ons use dedicated scripts for smaller multiplayer battles.
    # Preserve the single-player list's order and labels for shared scripts.
    single, multi = ADDON_LISTS
    online = lists.get(multi) or []
    missions = list_missions({**tables, single: lists.get(single) or [], multi: online})
    seen = {row["script"] for row in missions}
    for row in list_missions({**tables, single: online, multi: online}):
        if row["script"] not in seen:
            missions.append(row)
            seen.add(row["script"])
    for row in missions:
        if row["script"] not in held:
            if row["script"] in stock_scripts:
                continue
            problems.append(f"{row['script']}: listed by {add_on.name} but not in its mission.lvl")
        elif declared and row["script"] not in declared:
            continue
        else:
            rows.append({**row, "addOn": add_on.name})
    return rows, problems


def read_path(spelling, own_root, game_lvl_pc):
    """The file a mission's read spelling (zero_mission2.read_spelling) names: "dc:..." in its own add-on's
    folder, "addon:<id>/..." in that add-on's (the mod's or an installed one), anything else in the game's
    (the virtual one with the mod's replacements, in a mod's run). None when it is not there."""
    from zero_mission2 import plain_spelling
    if spelling.startswith("dc:"):
        base = own_root
    elif spelling.startswith("addon:"):
        name = spelling[6:].partition("/")[0]
        base = next((a.root for a in zero_addon.add_ons(game_lvl_pc) if a.name.lower() == name), None)
    else:
        base = game_lvl_pc
    parts = [part for part in plain_spelling(spelling).split("/") if part]
    found = child(base, *parts) if base is not None and parts else None
    return found if found and found.is_file() else None


def world_plans(missions, game_lvl_pc):
    """The worlds each add-on map's missions are fought in (zero_addon.MOD_WORLDS). `missions` holds
    (row, manifest, add-on root, its mission.lvl) in list order. A map's world is the one every mission reads
    (its own <planet>/<map>.lvl first, as the game's maps are, else the first mission's first), the others any
    of them reads are loaded beside it, and when its missions share no world, those whose first world differs
    from the first mission's are fought on a map of their own, named for the map and the mission's era letter
    (its plan's "nameOf" is the map its missions are named for). A map whose worlds are not found keeps only
    its mission.lvl ("worlds" empty).
    Returns ({map: plan}, {script: map}, problems): the map each mission is prepared on where that changes."""
    from zero_mission2 import plain_spelling as plain, read_spelling, sky_read, world_reads
    plans, moved, problems = {}, {}, []
    by_map = {}
    for row, manifest, root, archive in missions:
        by_map.setdefault(row["map"], []).append((row, manifest, root, archive))
    taken = set(by_map)

    for map_id, entries in by_map.items():
        reads = [(entry, world_reads(entry[1], entry[0].get("addOn"))) for entry in entries]
        reads = [(entry, found) for entry, found in reads if found]
        if not reads:
            continue
        convention = f"{map_id[:3]}/{map_id}.lvl"
        common = [s for s, _ in reads[0][1] if all(any(s == t for t, _ in found) for _, found in reads[1:])]
        groups = {}
        if common:
            first = next((s for s in common if plain(s) == convention), common[0])
            groups[map_id] = (first, reads)
        else:
            for entry, found in reads:
                lead = found[0][0]
                key = next((k for k, (s, _) in groups.items() if s == lead), None)
                if key is None:
                    if not groups:
                        key = map_id
                    else:
                        script = entry[0]["script"]
                        letter = script[len(map_id)] if script.startswith(map_id) and len(script) > len(map_id) else "x"
                        key = f"{map_id}{letter}"
                        n = 2
                        while key in taken:
                            key, n = f"{map_id}{letter}{n}", n + 1
                        taken.add(key)
                    groups[key] = (lead, [])
                groups[key][1].append((entry, found))
        for key, (primary, members) in groups.items():
            worlds, keys = [], set()
            for spelling in dict.fromkeys([primary] + [s for _, found in members for s, _ in found]):
                root = members[0][0][2]
                path = read_path(spelling, root, game_lvl_pc)
                if path is None:
                    problems.append(f"{map_id}: {spelling} is read by its missions but is not there")
                    continue
                folder, _, file = plain(spelling).rpartition("/")
                folder = folder.replace("/", ".")
                world_key = None
                if worlds:
                    world_key, n = f"world.{folder}.{file[:-4]}", 2
                    while world_key in keys:
                        world_key, n = f"world.{folder}.{file[:-4]}.{n}", n + 1
                    keys.add(world_key)
                worlds.append({"read": spelling, "path": path.as_posix(), "key": world_key})
            if not worlds or worlds[0]["read"] != primary:
                continue
            sky = None
            for (row, manifest, root, _), _ in members:
                found = sky_read(manifest, row.get("addOn"))
                path = read_path(found[0], root, game_lvl_pc) if found else None
                if path is not None:
                    sky = {"read": found[0], "path": path.as_posix()}
                    break
            plans[key] = {"worlds": worlds, "sky": sky, "mission": Path(members[0][0][3]).as_posix()}
            # Nested add-ons load their own shared models and class definitions alongside
            # the game archives. In particular, their starting command posts can live here.
            shared = []
            for (row, manifest, root, _), _ in members:
                for call in manifest.get("calls", []):
                    if call.get("name", call.get("function")) != "ReadDataFile":
                        continue
                    args = call.get("args") or []
                    if not args or not isinstance(args[0], str):
                        continue
                    source = read_spelling(args[0], row.get("addOn"))
                    if plain(source) not in ("core/ingame.lvl", "core/common.lvl"):
                        continue
                    path = read_path(source, root, game_lvl_pc)
                    if path and path.as_posix() not in shared:
                        shared.append(path.as_posix())
            if shared:
                plans[key]["shared"] = shared
            if members[0][0][0].get("addOn"):
                # The add-on whose "../../addon/<id>/" reads are its own (zero_mission2.read_spelling).
                plans[key]["addOn"] = members[0][0][0]["addOn"]
            if key != map_id:
                # Its missions keep their names (<map><era>_<mode>): the map they are named for.
                plans[key]["nameOf"] = map_id
            for (row, _, _, _), _ in members:
                if key != map_id:
                    moved[row["script"]] = key
    # Every add-on map names its mission.lvl, worlds or not: in a mod's run a map the plan does not name is
    # one of the game's, whose missions are the game's own (zero_mission2.mission_archive).
    for row, _, _, archive in missions:
        plans.setdefault(moved.get(row["script"], row["map"]),
                         {"worlds": [], "sky": None, "mission": Path(archive).as_posix()})
    return plans, moved, problems


def sky_replaced_maps(replaces, maps):
    """The maps of `maps` whose battles read a space sky the mod replaces: every one of the sky's folder, as
    every space battle of the game reads SPA\\spa_sky.lvl."""
    folders = {target.partition("/")[0] for target in replaces if target.partition("/")[2] == SKY_ARCHIVE}
    return sorted(map_id for map_id in maps if map_id[:3] in folders)


def dc_sides(manifest):
    """The armies a mission reads from its own add-on ("dc:SIDE\\\\<army>.lvl" or the same file spelled from
    the game's folder, "../../addon/<name>/data/_lvl_pc/SIDE/<army>.lvl"; zero_mission2.read_spelling), lower case."""
    from zero_mission2 import read_spelling
    found = set()
    for call in (manifest or {}).get("calls", []):
        args = call.get("args") or []
        if call.get("name", call.get("function")) != "ReadDataFile" or not args or not isinstance(args[0], str):
            continue
        path = read_spelling(args[0])
        parts = path[3:].split("/") if path.startswith("dc:") else []
        if len(parts) == 2 and parts[0] == "side" and parts[1].endswith(".lvl"):
            found.add(parts[1][:-4])
    return found


def text(locl, key, fallback):
    """A text table's wording for `key` (its tables are keyed by the key's FNV-1a hash), else `fallback`."""
    from zero_hash import fnv1a
    try:
        found = locl.get(fnv1a(key)) if isinstance(key, str) else None
    except UnicodeEncodeError:
        # Literal labels need not fit the game's single-byte localization keys.
        return fallback
    return found.strip() if isinstance(found, str) and found.strip() else fallback


def game_sides(manifest):
    """The armies a mission reads from the game's own folder ("SIDE\\<army>.lvl"), lower case."""
    found = set()
    for call in (manifest or {}).get("calls", []):
        args = call.get("args") or []
        if call.get("name", call.get("function")) != "ReadDataFile" or not args or not isinstance(args[0], str):
            continue
        norm, _ = zero_addon.normalize_addon_path(args[0].split(";", 1)[0])
        if norm[:3].lower() == "dc:":
            continue
        parts = norm.lower().split("/")
        if len(parts) == 2 and parts[0] == "side" and parts[1].endswith(".lvl"):
            found.add(parts[1][:-4])
    return found


def _random_script_names(archive):
    """Identifier constants in compiled setup scripts that choose between alternatives at random."""
    from zero_scripts2 import script_index
    choices = {}
    for script, body in script_index(archive.read_bytes()).items():
        if not body or not body.startswith(b"\x1bLua\x50\x01\x04\x04"):
            continue
        # PC Lua 5.0 string constants, as in zero_mission2.layer_name_parts.
        names = dict.fromkeys(value.decode("ascii").lower() for size, value in
                              re.findall(rb"\x04(.{4})([A-Za-z0-9_]+)\x00", body, re.DOTALL)
                              if int.from_bytes(size, "little") == len(value) + 1)
        if "random" in names:
            choices[script] = tuple(names)
    return choices


def _include_random_units(manifest, scripts, side_dir, side_classes):
    """The recorder sees one roll. A different seed can choose another class in the same script.
    Append only alternatives that the add-on army itself defines, after its recorded requests."""
    from zero_mission2 import read_spelling
    from zero_swbf2 import read_all_classes
    choices = [scripts[name.lower()] for name in manifest.get("loaded_scripts", []) if name.lower() in scripts]
    if not choices:
        return manifest
    calls = []
    for call in manifest["calls"]:
        args = call["args"]
        if call["name"] == "ReadDataFile" and args:
            path = read_spelling(args[0])
            if path.startswith("dc:side/") and path.endswith(".lvl") and path.count("/") == 1:
                requested = {name.lower() for name in args[1:] if isinstance(name, str)}
                candidates = dict.fromkeys(name for group in choices if requested.intersection(group)
                                           for name in group if name not in requested)
                side = side_dir / path.split("/")[1]
                if candidates and side.is_file():
                    if side not in side_classes:
                        side_classes[side] = {name.lower() for name in read_all_classes(side.read_bytes())["entc"]}
                    extra = [name for name in candidates if name in side_classes[side]]
                    if extra:
                        call = {**call, "args": [*args, *extra]}
        calls.append(call)
    return {**manifest, "calls": calls}


def _entity_sides(manifest, add_on, owners, joined):
    """Give nested Entity/<group>/<army>.lvl reads ordinary scoped side names.
    Missions of another add-on can request exactly the same archive."""
    calls = []
    for call in manifest.get("calls", []):
        args = call.get("args") or []
        if call.get("name", call.get("function")) == "ReadDataFile" and args and isinstance(args[0], str):
            raw, sep, suffix = args[0].partition(";")
            path, explicit = zero_addon.normalize_addon_path(raw)
            match = re.fullmatch(r"dc:entity/([a-z0-9_]+)/([a-z0-9_]+)\.lvl", path.lower())
            owner = owners.get(explicit) if explicit else add_on
            if match and owner:
                group, side = match.groups()
                source = child(owner.root, "entity", group, f"{side}.lvl")
                if source and source.is_file():
                    key = hashlib.sha256(f"{owner.name}/{group}".encode()).hexdigest()[:16]
                    target = f"entity_{key}__{side}.lvl"
                    destination = joined / target
                    if not destination.exists():
                        destination.write_bytes(source.read_bytes())
                    call = {**call, "args": [f"dc:SIDE/{target}{sep}{suffix}", *args[1:]]}
        calls.append(call)
    return {**manifest, "calls": calls}


def _missing_world_layers(plan, requested, cache):
    """Check named packages once per primary world. Leave malformed archives to the map reader."""
    from ucfb import named_subarchives, root_section
    from zero_hash import fnv1a

    if not requested or not plan or not plan.get("worlds"):
        return []
    path = Path(plan["worlds"][0]["path"])
    if path not in cache:
        cache[path] = None
        if path.stat().st_size:
            with path.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
                if root_section(data):
                    cache[path] = {key for key, _, _ in named_subarchives(data)}
    available = cache[path]
    return [name for name in requested if available is not None and fnv1a(name) not in available]


def _sanitize_addon_manifest(manifest, add_on, active_lvl_pc, scoped_sides, problems):
    """Rewrite an add-on mission manifest's ReadDataFile requests so relative add-on paths
    use `dc:`, colliding per-addon sides resolve to their isolated `<addon>__<side>` archives,
    and missing optional `dc:` archives fall back to stock or are dropped cleanly. A read of another add-on's
    folder ("../../addon/<other>/data/_lvl_pc/...") is that add-on's file (zero_mission2.read_spelling) and
    stays as written."""
    new_calls = []
    for call in (manifest or {}).get("calls", []):
        args = call.get("args") or []
        if call.get("name", call.get("function")) != "ReadDataFile" or not args or not isinstance(args[0], str):
            new_calls.append(call)
            continue
        raw_path = args[0]
        path_part, sep, suffix = raw_path.partition(";")
        norm, explicit_addon = zero_addon.normalize_addon_path(path_part)
        if explicit_addon is not None and explicit_addon != add_on.name:
            new_calls.append(call)
            continue
        is_dc = norm[:3].lower() == "dc:"
        rel = norm[3:] if is_dc else norm
        parts = [p for p in rel.split("/") if p]
        if len(parts) == 2 and parts[0].lower() == "side" and parts[1].lower().endswith(".lvl"):
            side = parts[1][:-4].lower()
            tail = (sep + suffix) if sep else ""
            if side in scoped_sides:
                target_side = scoped_sides[side]
                new_calls.append({**call, "args": [f"dc:SIDE/{target_side}.lvl{tail}", *args[1:]]})
                continue
            if is_dc or not child(active_lvl_pc, "side", f"{side}.lvl"):
                if child(add_on.root, "side", f"{side}.lvl"):
                    new_calls.append({**call, "args": [f"dc:SIDE/{side}.lvl{tail}", *args[1:]]})
                elif child(active_lvl_pc, "side", f"{side}.lvl"):
                    new_calls.append({**call, "args": [f"SIDE/{side}.lvl{tail}", *args[1:]]})
                else:
                    note = f"{add_on.name}: skipped missing optional archive {raw_path}"
                    if note not in problems:
                        problems.append(note)
                continue
        elif is_dc and parts:
            if parts[0].lower() not in ("sound", "load") and not child(add_on.root, *parts):
                note = f"{add_on.name}: skipped missing optional archive {raw_path}"
                if note not in problems:
                    problems.append(note)
                continue
            if explicit_addon is not None:
                tail = (sep + suffix) if sep else ""
                new_calls.append({**call, "args": [f"{norm}{tail}", *args[1:]]})
                continue
        new_calls.append(call)
    return {**manifest, "calls": new_calls}


def joined_archive(first, second):
    """One archive holding the chunks of `first`, then those of `second`: an army a mission reads
    from the game and from its add-on, as the game loads both (the later definition of a class
    replacing the earlier)."""
    import struct
    bodies = []
    for data in (first, second):
        if data[:4] != b"ucfb":
            raise ValueError("not an archive")
        size = struct.unpack_from("<I", data, 4)[0]
        body = data[8:8 + size]
        bodies.append(body + b"\0" * (-len(body) % 4))
    return b"ucfb" + struct.pack("<I", sum(map(len, bodies))) + b"".join(bodies)


def map_name(locl, map_id):
    """The map's name as its add-on's text names it (`mapname.name.<map>`, as the loading screen reads
    it), else its id in capitals."""
    return text(locl, f"mapname.name.{map_id}", map_id.upper())


def menu_missions(rows, finished, locl):
    """Prepare one receipt entry per mission whose setup was recorded, preferring the add-on's own entry."""
    missions = {}
    for row in rows:
        mission_id = f"swbf2/{row['map']}:{row['era']}:{row['mode']}"
        if mission_id in missions:
            continue
        ready = f"map:{row['map']}" in finished and f"effects:{row['map']}" in finished
        # A v1.3 change.name can be either a localization key or a literal name.
        missions[mission_id] = {
            "id": mission_id,
            **{k: row[k] for k in ("map", "era", "mode", "script", "online", "addOn") if k in row},
            "mapName": map_name(locl, row.get("nameOf", row["map"])),
            "modeName": text(locl, row.get("modeName"), row.get("modeLabel") or row["mode"]),
            "eraName": text(locl, row.get("eraName"), row.get("eraLabel") or row["era"]),
            "prepared": ready, "plays": ready,
        }
    return list(missions.values())


def install(work, root):
    """Move what one step wrote into the mod's folder, its sound index merged with the others'."""
    from zero_outputs2 import SOUND_INDEX, merge_sound_index
    for path in sorted(p for p in work.rglob("*") if p.is_file()):
        rel = path.relative_to(work).as_posix()
        if rel == SOUND_INDEX:
            continue
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        replace(path, target)
    if (work / SOUND_INDEX).is_file():
        merge_sound_index(root, work)


def same_file(a, b):
    try:
        if a.stat().st_size != b.stat().st_size:
            return False
        with a.open("rb") as x, b.open("rb") as y:
            while True:
                left, right = x.read(1 << 20), y.read(1 << 20)
                if left != right:
                    return False
                if not left:
                    return True
    except OSError:
        return False


def read_together(path):
    """A JSON index with the files beside it that it names (an army's anim_banks.json and the
    anim_banks.bin its clip offsets point into): one is only right with the others."""
    if path.suffix != ".json":
        return [path]
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return [path]
    return [path] + [p for p in path.parent.iterdir() if p.suffix == ".bin" and f'"{p.name}"' in text]


def drop_library_copies(root, base):
    """Remove the files a run wrote that the library has byte for byte at the same place (the game's own
    voice-over streams, for one): a battle reads the mod's folder over the library, so it reads the same
    bytes either way. An index and the data it names go together: a changed index keeps its unchanged
    data, since a battle may lay this mod over another mod's prepared folder rather than the library,
    and that folder's own data would not match this index. Returns the bytes freed."""
    freed = 0
    files = sorted((p for p in root.rglob("*") if p.is_file()), reverse=True)
    same = set()
    for path in files:
        rel = path.relative_to(root)
        rel_str = rel.as_posix()
        if (
            rel_str in (RECEIPT, OPTIONS_RECEIPT, ".prepare.lock", ".bfe-family.json")
            or rel_str.startswith(OPTIONS_DIR + "/")
        ):
            continue
        if same_file(path, base / rel):
            same.add(path)
    for path in files:
        if path.suffix == ".json":
            group = read_together(path)
            if not all(p in same for p in group):
                same.difference_update(group)
    for path in files:
        if path in same:
            freed += path.stat().st_size
            path.unlink()
    for folder in sorted((p for p in root.rglob("*") if p.is_dir()), key=lambda p: len(p.parts), reverse=True):
        try:
            folder.rmdir()
        except OSError:
            pass
    return freed


def enhanced_sound_wanted(args, base):
    """Whether the run makes the Enhanced sound of the mod's own sound: not when it is left out
    (--no-enhanced-sound, or the optional work deferred), the tools for it are missing, or the library
    has none."""
    from prepare import ffmpeg_ok, has_modules
    return (not getattr(args, "no_enhanced_sound", False)
            and has_modules("numpy", "scipy", "soundfile", "soxr") and ffmpeg_ok()
            and zero_mod_sound.wanted(base))


def save(path, data):
    temp = path.with_name(path.name + ".tmp")
    temp.write_bytes(json.dumps(data, indent=1, sort_keys=True).encode("utf-8"))
    replace(temp, path)


def _replaces_stamp(replaces):
    rows = []
    for target, src in sorted(replaces.items()):
        try:
            st = src.stat()
            rows.append([target, st.st_size, int(st.st_mtime_ns)])
        except OSError:
            rows.append([target, 0, 0])
    return rows


def _extra_string_targets_with_locl(replaces, interface_addon=None):
    found = []
    for target, path in extra_string_archives(replaces, interface_addon=interface_addon):
        try:
            data = path.read_bytes()
        except OSError:
            continue
        if len(data) >= 8 and data[:4] == b"ucfb" and locl_languages(data):
            found.append(target)
    return found


def shader_patch_settings():
    """The Shader Patch settings file BFE_MOD_SHADER_PATCH names, when it is there."""
    named = os.environ.get(SHADER_PATCH, "")
    return Path(named) if named and Path(named).is_file() else None


def post_effects_stamp(settings):
    """A short digest of the files the post effects are read from and of the reader."""
    from zero_post_effects import VERSION, sources
    digest = hashlib.sha256(f"post-effects {VERSION} {os.environ.get(MOD_NAME, '')}".encode())
    for path in sources(settings):
        digest.update(path.read_bytes())
    return digest.hexdigest()[:16]


def prepare_mod(args):
    from prepare import Ran, emit, run_steps, run_tool, say, step, why
    from zero_hud2 import has_hud_files, write_hud_files
    from zero_load2 import write_loading_screen

    base = base_library()
    if PUBLIC.resolve() == base.resolve():
        raise ValueError("A mod needs its own output folder outside the game library.")
    PUBLIC.mkdir(parents=True, exist_ok=True)
    receipt_path = PUBLIC / RECEIPT
    try:
        receipt = json.loads(receipt_path.read_bytes())
    except (OSError, ValueError):
        receipt = {}
    add_ons = zero_addon.mod_add_ons()
    replaces = load_replaces()
    options_spec = load_options_spec()
    effects_settings = shader_patch_settings()
    if not add_ons and not replaces and not effects_settings:
        emit("error", message="The mod has no add-on folder or replacement files to prepare.")
        return 2

    prof = zero_family_profile()
    interface_addon = find_interface_addon_dir(replaces, extra_paths=[a.root for a in add_ons])
    if interface_addon is not None:
        os.environ["BFE_INTERFACE_ADDON_DIR"] = str(interface_addon)
    else:
        os.environ.pop("BFE_INTERFACE_ADDON_DIR", None)

    _, shell_archive = MISSION_LIST
    stock_tables = read_mission_list_tables(resolve(GAME, shell_archive))
    stock_listed = listed_missions(GAME, tables=stock_tables)
    stock_maps = {row["map"] for row in stock_listed}
    stock_scripts = {row["script"] for row in stock_listed}
    stock_by_map = {}
    for row in stock_listed:
        stock_by_map.setdefault(row["map"], []).append(row)

    plan = classify_replaces(replaces, interface_addon=interface_addon) if replaces else None
    contributed_strings = _extra_string_targets_with_locl(replaces, interface_addon=interface_addon) if replaces else []
    problems = []
    if replaces:
        problems.extend(no_effect_notes(
            replaces,
            SWBF2,
            contributed_strings=contributed_strings,
            handled_targets=option_owned_targets(options_spec),
        ))

    scratch = Path(tempfile.mkdtemp(prefix="manifests-", dir=PUBLIC))
    install_lock = threading.Lock()
    try:
        if replaces:
            virt_root, active_lvl_pc = build_virtual_game(
                GAME, replaces, prof, scratch, interface_addon=interface_addon
            )
        else:
            virt_root = None
            active_lvl_pc = GAME

        # Read the active mission list (including v1.3 era/mode extensions when shell.lvl is replaced).
        active_tables = stock_tables
        active_listed = stock_listed
        added_stock_rows = []
        if plan and (plan["shell_lvl"] or plan["mission_lvl"]):
            try:
                active_tables = read_mission_list_tables(resolve(active_lvl_pc, shell_archive))
                active_listed = listed_missions(active_lvl_pc, tables=active_tables)
                added_stock_rows = [row for row in active_listed if row["script"] not in stock_scripts]
            except (OSError, ValueError, RuntimeError) as error:
                problems.append(f"shell.lvl: could not read extended mission list ({error})")

        active_by_map = {}
        for row in active_listed:
            active_by_map.setdefault(row["map"], []).append(row)

        addon_tables = with_extended_tables(active_tables)
        rows = []
        for add_on in add_ons:
            try:
                found, left_out = addon_missions(add_on, addon_tables, stock_maps, stock_scripts)
            except (OSError, ValueError, RuntimeError) as error:
                problems.append(f"{add_on.name}: its addme script could not be read ({error})")
                continue
            rows.extend(row for row in found if row["script"] not in {r["script"] for r in rows})
            problems.extend(left_out)

        if add_ons and not rows and not replaces:
            emit("error", message="The mod offers no mission this engine can prepare.", problems=problems)
            save(receipt_path, {"version": RECEIPT_VERSION, "swbf2Version": PREPARED_VERSION, "complete": False,
                                "missions": [], "problems": problems, "family": SWBF2})
            return 1

        # Each mission's setup, read from its own add-on's mission.lvl, then the worlds the missions of each
        # map are fought in (world_plans): a mission may be moved to a map of its own. On the way, the armies
        # each add-on's missions read from its own folder.
        add_on_by_name = {add_on.name: add_on for add_on in add_ons}
        by_map = {}
        for row in rows:
            by_map.setdefault(row["map"], []).append(row)
        read = []
        addon_present_sides = {}
        addon_reads_stock_side = {}
        for map_id, map_rows in by_map.items():
            for row in map_rows:
                add_on = add_on_by_name.get(row.get("addOn"))
                archive = child(add_on.root, "mission.lvl") if add_on else None
                archive = archive or mission_archive(map_id)
                try:
                    manifest = read_mission_manifest(archive, row["script"])
                except (OSError, ValueError, RuntimeError) as error:
                    problems.append(f"{row['script']}: its setup could not be recorded ({error})")
                    continue
                read.append((row, manifest, add_on.root if add_on else None, archive))
                if add_on is None:
                    continue
                for side in dc_sides(manifest):
                    if child(add_on.root, prof.side_dir, f"{side}.lvl"):
                        addon_present_sides.setdefault(add_on.name, set()).add(side)
                addon_reads_stock_side.setdefault(add_on.name, set()).update(game_sides(manifest))
        plans, moved, plan_problems = world_plans(read, active_lvl_pc)
        problems.extend(plan_problems)
        os.environ.pop(zero_addon.MOD_WORLDS, None)
        if plans:
            plan_file = scratch / "worlds.json"
            plan_file.write_text(json.dumps(plans, sort_keys=True), encoding="utf-8")
            os.environ[zero_addon.MOD_WORLDS] = str(plan_file)

        # Isolate colliding per-addon sides as `<addon>__<side>` in BFE_MOD_SIDE_DIR so separate
        # add-ons and replacement sides never clobber one another.
        side_owners = {}
        for aname, present in addon_present_sides.items():
            for side in present:
                side_owners.setdefault(side, []).append(aname)
        joined = scratch / "sides"
        joined.mkdir()
        os.environ[zero_addon.MOD_SIDE_DIR] = str(joined)
        scoped_by_addon = {}
        own = set()
        for aname, present in sorted(addon_present_sides.items()):
            add_on = add_on_by_name[aname]
            scoped_by_addon[aname] = {}
            for side in sorted(present):
                game_archive = child(active_lvl_pc, prof.side_dir, f"{side}.lvl")
                mine = child(add_on.root, prof.side_dir, f"{side}.lvl")
                collides = bool(game_archive and game_archive.is_file()) or len(side_owners.get(side, ())) > 1
                target_side = f"{aname}__{side}" if collides else side
                scoped_by_addon[aname][side] = target_side
                own.add(target_side)
                if game_archive and game_archive.is_file() and mine and mine.is_file():
                    (joined / f"{target_side}.lvl").write_bytes(
                        joined_archive(game_archive.read_bytes(), mine.read_bytes())
                    )
                elif mine and mine.is_file():
                    (joined / f"{target_side}.lvl").write_bytes(mine.read_bytes())

        # Second pass: each add-on mission's manifest reads its scoped sides and drops missing optional
        # archives; a mission world_plans moved is prepared on its own map, keeping the name it was written for.
        manifests, stock, sides, recorded = {}, set(), {}, []
        script_choices, side_classes, layer_cache = {}, {}, {}
        for row, manifest, _, archive in read:
            add_on = add_on_by_name.get(row.get("addOn"))
            if add_on is not None:
                manifest = _sanitize_addon_manifest(manifest, add_on, active_lvl_pc,
                                                    scoped_by_addon.get(add_on.name, {}), problems)
                manifest = _entity_sides(manifest, add_on, add_on_by_name, joined)
                if dc_sides(manifest):
                    if archive not in script_choices:
                        script_choices[archive] = _random_script_names(archive)
                    manifest = _include_random_units(manifest, script_choices[archive], joined, side_classes)
            if row["script"] in moved:
                row = {**row, "map": moved[row["script"]], "nameOf": row["map"]}
            map_id = row["map"]
            # One advertised mode can request a package that the add-on never shipped.
            # Keep the other modes on the map and report the exact missing layers.
            assets = mission_assets(manifest, map_id)
            missing = _missing_world_layers(plans.get(map_id), assets["layers"], layer_cache)
            if missing:
                problems.append(f"{row['script']}: skipped mission with missing world layers {', '.join(missing)}")
                continue
            manifests.setdefault(map_id, []).append(manifest)
            recorded.append(row)
            own |= dc_sides(manifest)
            stock |= game_sides(manifest)
            for side, names in assets["sides"].items():
                units = sides.setdefault(side, [])
                units.extend(name for name in names if name not in units)

        # Replacement worlds, stock maps whose scripts in mission.lvl changed, and maps with
        # missions added by a replacement shell.lvl (such as v1.3 Campaign missions + spa2/spa4).
        replace_worlds = set(plan["worlds"]) if plan else set()
        sky_maps = sky_replaced_maps(replaces, stock_by_map)
        if sky_maps:
            replace_worlds.discard(SKY_ARCHIVE[:-4])
            replace_worlds.update(sky_maps)
        if plan and plan["mission_lvl"]:
            replace_worlds.update(changed_stock_maps(GAME, active_lvl_pc, active_listed))
        for row in added_stock_rows:
            replace_worlds.add(row["map"])
        active_mission_lvl = resolve(active_lvl_pc, "mission.lvl")
        replace_map_manifests = {}
        recorded_replacements = set()
        extra_needed_sides = {}
        for map_id in sorted(replace_worlds):
            map_rows = active_by_map.get(map_id) or []
            if not map_rows:
                if map_id not in by_map and map_id not in manifests:
                    problems.append(f"{map_id}: no mission uses this world archive.")
                continue
            addon_scripts_for_map = {r["script"] for r in by_map.get(map_id, ())}
            recorded_for_map = []
            for row in map_rows:
                if row["script"] in addon_scripts_for_map:
                    continue
                try:
                    manifest = read_mission_manifest(active_mission_lvl, row["script"])
                except (OSError, ValueError, RuntimeError) as error:
                    problems.append(f"{row['script']}: its setup could not be recorded ({error})")
                    continue
                recorded_for_map.append(manifest)
                recorded_replacements.add(row["script"])
                for side, names in mission_assets(manifest, map_id)["sides"].items():
                    units = extra_needed_sides.setdefault(side, [])
                    for raw_name in names:
                        cleaned = clean_unit_name(raw_name)
                        if cleaned and cleaned not in units:
                            units.append(cleaned)
            if recorded_for_map:
                replace_map_manifests[map_id] = recorded_for_map

        # Sound replacements and companion Tatooine music fix: identify affected stock maps.
        sublevel_hashes = set()
        if plan and plan["sound_archives"]:
            import zero_sound
            for target, path in sorted(replaces.items()):
                if target.startswith("sound/") and target.endswith(".lvl"):
                    try:
                        sublevel_hashes.update(zero_sound.archive_contents(path.read_bytes()).get("sublevels", {}).keys())
                    except (OSError, ValueError, KeyError):
                        pass
        audio_only_maps = {}
        affected_audio_ids = set()
        if plan and plan["sound"]:
            affected_audio_ids.update(sound_affected_maps(replaces, base, sublevel_hashes))
        if plan and plan["tat_music_fix"]:
            affected_audio_ids.update(m for m in ("tat2", "tat3") if m in active_by_map)
        for map_id in sorted(affected_audio_ids):
            if map_id in by_map or map_id in replace_map_manifests:
                continue
            map_rows = active_by_map.get(map_id) or []
            recorded_for_map = []
            for row in map_rows:
                try:
                    recorded_for_map.append(read_mission_manifest(active_mission_lvl, row["script"]))
                except (OSError, ValueError, RuntimeError) as error:
                    problems.append(f"{row['script']}: its sound setup could not be recorded ({error})")
            if recorded_for_map:
                audio_only_maps[map_id] = recorded_for_map

        # Supply stock side archives as parent class sources for custom add-on armies.
        os.environ[zero_addon.MOD_SIDES] = ",".join(sorted(own))
        parent_candidates = set(stock - own)
        if add_ons:
            side_folder = child(active_lvl_pc, prof.side_dir)
            if side_folder and side_folder.is_dir():
                for p in side_folder.iterdir():
                    if p.is_file() and p.suffix.lower() == ".lvl" and not p.stem.lower().endswith("shell"):
                        parent_candidates.add(p.stem.lower())
        parents = [zero_addon.side_archive(side, active_lvl_pc) for side in sorted(parent_candidates)]
        os.environ["BFE_MOD_PARENTS"] = os.pathsep.join(str(p) for p in parents if p and p.is_file())

        # Sides to prepare: add-on sides + replaced sides + sides needing new classes from changed/added missions.
        replaced_sides = set(plan["sides"]) if plan else set()
        prepare_sides = {}
        for side, names in sides.items():
            have = library_units(base, side)
            if side in own or side in replaced_sides or not have or any(n.lower() not in have for n in names):
                prepare_sides[side] = list(names)
        unread = unread_sides(replaced_sides, base, sides, extra_needed_sides)
        for side in unread:
            problems.append(f"side/{side}.lvl: no battle reads this army.")
        for side in sorted(replaced_sides - set(unread)):
            units = prepare_sides.setdefault(side, [])
            for name in library_requested_units(base, side):
                if name not in units:
                    units.append(name)
        for side, names in extra_needed_sides.items():
            have = library_units(base, side) | set(library_requested_units(base, side))
            if side in prepare_sides or not have or any(n.lower() not in have for n in names):
                units = prepare_sides.setdefault(side, list(library_requested_units(base, side)))
                for name in names:
                    if name.lower() not in units:
                        units.append(name.lower())

        addon_core_archives = [
            (f"addon/{a.name}/core.lvl", core)
            for a in add_ons
            if (core := child(a.root, "core.lvl")) is not None and core.is_file()
        ]

        inputs = hashlib.sha256(json.dumps([
            RECEIPT_VERSION,
            PREPARED_VERSION,
            sorted(os.environ.get(zero_addon.MOD_ADDONS, "").split(os.pathsep)),
            _replaces_stamp(replaces),
            options_stamp(options_spec),
            interface_addon.as_posix() if interface_addon else "",
            [m for ms in manifests.values() for m in ms],
            [m for ms in replace_map_manifests.values() for m in ms],
            sorted(audio_only_maps.keys()),
            sorted((key, [w["read"] for w in plan_["worlds"]], (plan_.get("sky") or {}).get("read"))
                   for key, plan_ in plans.items()),
        ], sort_keys=True).encode()).hexdigest()
        done = set(receipt.get("done") or []) if receipt.get("inputs") == inputs else set()

        steps = []

        def in_work(action):
            def run():
                work = Path(tempfile.mkdtemp(prefix="products-", dir=PUBLIC / ".locks"))
                try:
                    result = action(work)
                    if result:
                        with install_lock:
                            install(work, PUBLIC)
                    return result
                except Exception as error:  # noqa: BLE001 - the step fails, the others go on
                    return Ran(False, [str(error)])
                finally:
                    rmtree(work, ignore_errors=True)
            return run

        def tool(work, name, *arguments):
            env = (
                dict(os.environ, BFE_CONTENT_DIR=str(work), BFE_GAME_DIR=str(virt_root))
                if virt_root is not None
                else dict(os.environ, BFE_CONTENT_DIR=str(work))
            )
            return run_tool(name, *arguments, env=env)

        (PUBLIC / ".locks").mkdir(parents=True, exist_ok=True)

        # Map + effects steps for add-on maps and replacement worlds (merging manifests
        # when a stock map has both replacement missions and add-on eras/modes).
        all_map_manifests = {}
        for map_id in sorted(set(manifests) | set(replace_map_manifests)):
            combined = list(replace_map_manifests.get(map_id, ())) + list(manifests.get(map_id, ()))
            if combined:
                all_map_manifests[map_id] = combined
        for map_id, map_manifests in all_map_manifests.items():
            if not map_manifests:
                continue
            paths = []
            for manifest in map_manifests:
                path = scratch / f"{map_id}-{manifest['script'].lower()}.json"
                path.write_text(json.dumps(manifest, sort_keys=True), encoding="utf-8")
                paths.append(path)
            flags = [v for p in paths for v in ("--manifest", p)]
            steps.append(step(f"map:{map_id}", "core", map_id, 8, True, in_work(
                lambda work, m=map_id, f=tuple(flags): tool(work, "extract.py", m, "--only", "map", *f))))

            def effects(work, m=map_id, ps=tuple(paths)):
                result = None
                for p in ps:
                    result = tool(work, "zero_fx2.py", m, p)
                    if not result:
                        return result
                return result
            steps.append(step(f"effects:{map_id}", "core", f"{map_id} effects", 2, True, in_work(effects),
                              after=(f"map:{map_id}",)))

        # Side steps.
        for side, names in sorted(prepare_sides.items()):
            flags = [v for raw_name in names if (name := clean_unit_name(raw_name)) for v in ("--unit", name)]
            steps.append(step(f"side:{side}", "core", side, 3, True, in_work(
                lambda work, s=side, f=tuple(flags): tool(work, "extract.py", "--only", "side", "--side", s, *f))))

        # The mod's user scripts read as class rules, with the bodies and pictures they name
        # (tools/zero_mod_skins.py), once its armies are written.
        skins_mod = zero_mod_skins.mod_id_of(options_spec)
        if skins_mod and zero_mod_skins.wanted(options_spec, replaces):
            # Every mission the mod's list offers (a replaced shell.lvl's added ones too), each
            # with whether it is a campaign mission (the scripts may ask IsCampaign()).
            skin_missions = scratch / "skins-missions.json"
            skin_missions.write_text(json.dumps(
                [{"key": row["script"].lower(), "archive": active_mission_lvl.as_posix(), "script": row["script"],
                  "campaign": row.get("mode") == "c"} for row in active_listed]
                + [{"key": row["script"].lower(), "archive": Path(mission_archive(row["map"])).as_posix(),
                    "script": row["script"], "campaign": row.get("mode") == "c"} for row in recorded]), encoding="utf-8")
            steps.append(step("skins", "core", "Class looks", 3, True, in_work(
                lambda work: tool(work, "zero_mod_skins.py", "--prepared", PUBLIC, "--base", base,
                                  "--missions", skin_missions, "--mod-id", skins_mod)), after=("side:",)))

        # First-person arms (for add-on sides, replaced sides/fpm, extra campaign sides, or replaced common/ingame).
        need_fp = bool(sides) or bool(prepare_sides) or bool(plan and plan["firstperson"])
        if need_fp:
            fp_all_sides = bool(plan and any(t in replaces for t in ("common.lvl", "ingame.lvl")))
            fp_target_sides = sorted(set(sides.keys()) | set(prepare_sides.keys()) | replaced_sides | set(plan["fpm_sides"] if plan else ()))

            def first_person(work):
                flags = []
                if fp_all_sides:
                    merged_sides = all_library_sides(base)
                    for side, names in {**prepare_sides, **sides}.items():
                        cur = merged_sides.setdefault(side, [])
                        cur.extend(n.lower() for n in names if n.lower() not in cur)
                    for side, names in sorted(merged_sides.items()):
                        units = library_units(PUBLIC, side) or library_units(base, side)
                        kept = [n for n in dict.fromkeys(n.lower() for n in names) if n in units]
                        if kept:
                            flags += ["--side", side, *[x for n in kept for x in ("--unit", n)]]
                else:
                    for side in fp_target_sides:
                        units = library_units(PUBLIC, side) or library_units(base, side)
                        wanted = sides.get(side) or prepare_sides.get(side) or sorted(units)
                        kept = [n for n in dict.fromkeys(n.lower() for n in wanted) if n in units]
                        if kept:
                            flags += ["--side", side, *[x for n in kept for x in ("--unit", n)]]
                return tool(work, "zero_fp2.py", "--game", active_lvl_pc, "--out", work, *flags) if flags else Ran(True, [])
            steps.append(step("firstperson", "core", "First-person arms", 2, True, in_work(first_person), after=("side:",)))

        # Shared common, HUD, loading screens, sounds, interface config, and extra localization tables.
        if plan and plan["common"]:
            steps.append(step("common", "core", "Shared data", 3, True, in_work(
                lambda work: tool(work, "extract.py", "--only", "common"))))
        if plan and plan["hud"] and not (has_hud_files(active_lvl_pc) or default_hud_archive(options_spec) is not None):
            # The mod's ingame.lvl leaves the HUD to an interface that brings no HUD archive we read
            # (neither a companion add-on's nor its options' default): the library's battle interface stays.
            problems.append("ingame.lvl: holds no HUD definitions; the game's own battle interface is kept.")
        elif plan and plan["hud"]:
            def run_hud(work):
                if options_spec:
                    write_hud_with_fallback(active_lvl_pc, work, options_spec)
                else:
                    write_hud_files(active_lvl_pc, work)
                return Ran(True, [])
            steps.append(step("hud", "core", "Battle interface", 3, True, in_work(run_hud)))
        if plan and plan["loading"]:
            def run_loading(work):
                write_loading_screen(active_lvl_pc, work)
                return Ran(True, [])
            steps.append(step("loading", "core", "Loading screens", 2, True, in_work(run_loading)))
        if plan and plan["sound_archives"]:
            def run_streams(work):
                extract_replaced_streams(replaces, base, work)
                return Ran(True, [])
            steps.append(step("sound-streams", "core", "Sound streams", 2, True, in_work(run_streams)))
        for map_id, map_manifests in sorted(audio_only_maps.items()):
            paths = []
            for manifest in map_manifests:
                path = scratch / f"audio-{map_id}-{manifest['script'].lower()}.json"
                path.write_text(json.dumps(manifest, sort_keys=True), encoding="utf-8")
                paths.append(path)
            flags = [v for p in paths for v in ("--manifest", p)]
            steps.append(step(f"audio:{map_id}", "core", f"{map_id} sound", 2, True, in_work(
                lambda work, m=map_id, f=tuple(flags): tool(work, "extract.py", m, "--only", "audio", *f))))
        if effects_settings:
            # Keyed by what the settings read, so a changed preset runs this step alone again.
            def run_post_effects(work, settings=effects_settings):
                from zero_post_effects import write_post_effects
                if write_post_effects(settings, work, os.environ.get(MOD_NAME, "")) is None:
                    with install_lock:
                        (PUBLIC / POST_EFFECTS).unlink(missing_ok=True)
                return Ran(True, [])
            steps.append(step(f"post-effects:{post_effects_stamp(effects_settings)}", "core", "Post effects", 1, True,
                              in_work(run_post_effects)))
        else:
            # Settings a mod no longer ships leave no effects behind.
            (PUBLIC / POST_EFFECTS).unlink(missing_ok=True)
        # The Enhanced sound of the mod's own banks and streams (tools/zero_mod_sound.py), once they are
        # all written; none when the library has none (the player's choice) or the run leaves it out.
        enhance = enhanced_sound_wanted(args, base)
        if not enhance or "sound:enhanced" not in done:
            # A resumed preparation may have used a different audio setting.
            staged = PUBLIC / "audio/enhanced"
            if staged.exists():
                rmtree(staged)
        if enhance:
            def run_enhanced_sound(work):
                result = zero_mod_sound.make(PUBLIC, base, work, args.jobs, run_tool, os.environ)
                return Ran(True, []) if result is None else result
            steps.append(step("sound:enhanced", "extra", "Enhancing the mod's sound", 6, True, in_work(run_enhanced_sound),
                              after=("map:", "audio:", "sound-streams", "common")))
        if interface_addon is not None:
            def run_interface_config(work):
                write_interface_scripts_config(interface_addon, work)
                return Ran(True, [])
            steps.append(step("interface-scripts", "core", "Interface battle settings", 1, True,
                              in_work(run_interface_config)))
        if plan and plan["user_scripts"]:
            def run_user_scripts(work):
                write_user_scripts(replaces, work)
                return Ran(True, [])
            steps.append(step("user-scripts", "core", "User scripts", 1, True,
                              in_work(run_user_scripts)))
        if contributed_strings or addon_core_archives:
            after_keys = tuple(k for k in ("common", "hud") if any(s[0] == k for s in steps))

            def run_strings():
                try:
                    with install_lock:
                        merge_extra_strings(
                            replaces, PUBLIC, base, SWBF2,
                            interface_addon=interface_addon, extra_archives=addon_core_archives,
                            full_merge=bool(add_ons),
                        )
                    return Ran(True, [])
                except Exception as error:  # noqa: BLE001 - report step failure cleanly
                    return Ran(False, [str(error)])
            steps.append(step("strings", "core", "Extra text tables", 1, True, run_strings, after=after_keys))

        if not steps:
            emit("error", message="The mod offers no mission or replacement this engine can prepare.", problems=problems)
            save(receipt_path, {"version": RECEIPT_VERSION, "swbf2Version": PREPARED_VERSION, "complete": False,
                                "missions": [], "problems": problems, "family": SWBF2})
            return 1

        emit("plan", total=sum(s[3] for s in steps), steps=[
            dict(key=k, phase=p, label=label, weight=w, available=a) for k, p, label, w, a, *_ in steps])
        failures = []
        state = {"version": RECEIPT_VERSION, "swbf2Version": PREPARED_VERSION, "inputs": inputs,
                 "done": sorted(done & {s[0] for s in steps}), "complete": False}

        def finish(item, result, started):
            key, phase, label, weight = item[:4]
            if key == "sound:enhanced" and not result:
                rmtree(PUBLIC / "audio/enhanced", ignore_errors=True)
                problems.append(f"Could not enhance the mod's audio. Using original sound. {why(result)}")
                say(problems[-1])
                result = Ran(True, [])
            error = "" if result else why(result)
            if result:
                state["done"] = sorted(set(state["done"]) | {key})
                save(receipt_path, {**state, "missions": [], "problems": problems, "family": SWBF2})
            else:
                failures.append({"id": key, "label": label, "error": error})
            emit("step", key=key, status="done" if result else "failed", phase=phase, label=label, weight=weight,
                 seconds=round(time.time() - started, 1), error=error)

        pending = []
        for item in steps:
            if item[0] in done:
                emit("step", key=item[0], status="done", cached=True, phase=item[1], label=item[2], weight=item[3])
            else:
                pending.append(item)
        save(receipt_path, {**state, "missions": [], "problems": problems, "family": SWBF2})
        run_steps(pending, args.jobs, finish)
        locl = zero_addon.localization(active_lvl_pc, first=True)
        for _, path in extra_string_archives(replaces, interface_addon=interface_addon):
            try:
                from zero_locl import localization as archive_locl
                for k, v in archive_locl(path.read_bytes(), "english", first=True).items():
                    locl[k] = v
            except (OSError, ValueError):
                pass
    finally:
        rmtree(scratch, ignore_errors=True)
        rmtree(PUBLIC / ".locks", ignore_errors=True)

    finished = set(state["done"])
    # A patch can expose missions already in the game's mission.lvl without
    # bringing a single add-on map. Keep them in both the menu's receipt and
    # the replacement overlay. A failed recording must not inherit another
    # mission's successful map and effects steps, even on a resumed run.
    added = [row for row in added_stock_rows if row["script"] in recorded_replacements]
    missions = menu_missions(recorded + added, finished, locl)
    shell_missions = [{k: row[k] for k in ("id", "map", "era", "mode", "script", "online", "prepared", "plays")}
                      for row in missions if "addOn" not in row]
    if shell_missions:
        save(PUBLIC / "missions.json", {"version": 2, "missions": shell_missions})
    else:
        (PUBLIC / "missions.json").unlink(missing_ok=True)
    complete = not failures and all(s[0] in finished for s in steps)
    # What the class looks step met (tools/zero_mod_skins.py), and the user scripts it does not read.
    for problem in zero_mod_skins.unread_scripts(options_spec, replaces) + (
            zero_mod_skins.problems_of(PUBLIC, skins_mod) if skins_mod else []):
        if problem not in problems:
            problems.append(problem)
    overlay_files, replaced_banks = [], []
    if complete:
        say(f"mod: {drop_library_copies(PUBLIC, base) // (1024 * 1024)} MB the library already holds left to it")
        if replaces and not add_ons:
            prune_manifest_deltas(PUBLIC, base, SWBF2)
        overlay_files, replaced_banks = overlay_inventory(PUBLIC)
        if options_spec:
            mission_src = replaces.get("mission.lvl") or resolve(GAME, "mission.lvl")
            prepare_mod_options(
                options_spec,
                replaces,
                base,
                GAME,
                PUBLIC,
                prof,
                stock_by_map,
                mission_src,
                args.jobs,
                say,
            )
            if skins_mod:
                zero_mod_skins.record_hidden(PUBLIC, skins_mod, OPTIONS_RECEIPT)
    save(receipt_path, {**state, "complete": complete, "missions": missions, "problems": problems,
                        "failures": failures, "family": SWBF2,
                        "overlayFiles": overlay_files, "replacedBanks": replaced_banks})
    for problem in problems:
        say(f"mod: {problem}")
    emit("finished", failed=[f["id"] for f in failures], failures=failures, addOnFailures=[], missions=len(missions))
    return 0 if complete else 1
