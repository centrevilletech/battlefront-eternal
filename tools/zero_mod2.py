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
import struct
import sys
import tempfile
import threading
import time
from collections import Counter
from pathlib import Path, PurePosixPath

import zero_addon
import zero_mod_resume
import zero_mod_skins
import zero_mod_sound
from zero_family import SWBF2, read_addon_listing, read_mission_manifest, read_script_globals
from zero_family import profile as zero_family_profile
from zero_locl import languages as locl_languages
from zero_mission2 import (LIST_GLOBALS, MISSION_LIST, PREPARED_VERSION, SKY_ARCHIVE, _table_rows, list_missions,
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
    write_hud_fonts,
    write_hud_with_fallback,
)
from zero_mod_replace import (_link_or_copy, bad_archives, build_virtual_game, extra_languages, extra_string_archives,
                              extract_replaced_streams, find_interface_addon_dir, is_user_script_target, load_replaces,
                              localized_table, merge_extra_strings,
                              no_effect_notes, overlay_inventory, prune_manifest_deltas, sound_affected_maps, step_error,
                              user_script_has_effect, write_interface_scripts_config, write_user_scripts)
from zero_paths import GAME, PUBLIC, child, extended, plain, resolve
from zero_retry import replace, rmtree

RECEIPT = ".prepare-mod.json"
# 2: untextured surfaces get a white stand-in (extract_swbf2.UNTEXTURED); 3: a soldier rooted at
# another dummy gets its root named DummyRoot (extract_swbf2._soldier_root_named);
# 4: replacement mod preparation, manifest deltas, overlayFiles and replacedBanks; 5 was taken by two
# changes at once, so 6 names both: the worlds an add-on map's missions read, whatever their names
# (world_plans), and a replaced space sky prepares the space maps again; and v1.3 extra eras/modes/missions,
# scoped per-addon sides, companion interface HUD/audio config.
# 7 includes missions offered by a replacement shell and the add-on's era and mode labels.
# 10 resolves nested side archives and the classes a mission selects from its packages.
# 11 keeps direct Entity armies and whole-file reads alongside named packages.
# 13 prepares an unfinished mod's models again: some held normals that are not numbers.
# 14 gives each set of sound archives a bank of its own.
RECEIPT_VERSION = 14
# The Shader Patch settings a mod ships, and the post effects prepared from them.
SHADER_PATCH = "BFE_MOD_SHADER_PATCH"
MOD_NAME = "BFE_MOD_NAME"
POST_EFFECTS = "common/post-effects.json"
ADDON_LISTS = LIST_GLOBALS[:2]
# The largest archive beside an add-on's missions looked through for scripts its addme script runs.
MAX_SCRIPT_ARCHIVE = 64 * 1024 * 1024
NON_WORLD_DIRS = frozenset({"side", "sound", "load", "movies", "fpm", "common", "shell"})


def base_library():
    raw = os.environ.get("BFE_BASE_CONTENT", "").strip()
    if not raw:
        raise ValueError("BFE_BASE_CONTENT does not name the prepared library")
    return extended(Path(raw).absolute())


def check_base_version(base):
    """A sparse mod must be prepared against the library that will supply its omitted files."""
    receipt = base / ".prepare-swbf2.json"
    if not receipt.exists():
        return  # A loose folder, without a managed library record.
    problem = "Prepare the Battlefront II game data with this version before preparing mods."
    try:
        data = json.loads(receipt.read_bytes())
    except (OSError, ValueError) as error:
        raise ValueError(problem) from error
    if not isinstance(data, dict) or data.get("swbf2Version") != PREPARED_VERSION or data.get("complete") is not True:
        raise ValueError(problem)


def _prepared_units(base, side):
    try:
        units = json.loads((base / "sides" / side / "units.json").read_bytes()).get("units")
    except (OSError, ValueError, AttributeError):
        return {}
    return units if isinstance(units, dict) else {}


def library_units(base, side):
    """The classes the library's prepared army holds (lower case); empty when it has none."""
    return {name.lower() for name in _prepared_units(base, side)}


def library_lacks(base, side, names):
    """Whether the library's prepared army holds not all of `names`: a class of it, or a package its run asked
    for too (one that brings classes of other names, or models alone, is no class of the army itself)."""
    have = library_units(base, side).union(library_requested_units(base, side))
    return not have or not have.issuperset(filter(None, map(clean_unit_name, names)))


def extended_game_sides(base, manifests):
    """The game's armies `manifests` ask for a class the library prepared none of (lower case)."""
    asked = {}
    for manifest in manifests:
        for call in (manifest or {}).get("calls", []):
            args = call.get("args") or []
            if call.get("name", call.get("function")) != "ReadDataFile" or not args or not isinstance(args[0], str):
                continue
            raw, _, inline = args[0].partition(";")
            path, _ = zero_addon.normalize_addon_path(raw)
            match = re.fullmatch(r"side/([^/]+)\.lvl", path.lower())
            if match:
                asked.setdefault(match[1], set()).update(filter(None, map(clean_unit_name, [inline, *args[1:]])))
    return {side for side, names in asked.items() if names and library_lacks(base, side, names)}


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


def changed_effect_missions(base, active_by_map, plan, already, setup, mission_lvl, problems):
    """Rebuild stock FX for a replaced army or shared archive, even on unchanged maps."""
    if not plan or not (plan["sides"] or plan["common"]):
        return {}
    changed = set(plan["sides"])
    pending = {}
    for map_id, rows in active_by_map.items():
        todo = [row["script"] for row in rows if row["script"] not in already]
        if not todo:
            continue
        try:
            missions = json.loads((base / "maps" / map_id / "map.json").read_bytes())["missions"]
        except (KeyError, OSError, TypeError, ValueError):
            missions = {}
        for script in todo:
            # Avoid recording a script when its prepared selector rules the side out.
            assets = missions.get(script) if isinstance(missions, dict) else None
            sides = assets.get("sides") if isinstance(assets, dict) else None
            if not plan["common"] and isinstance(sides, dict) and changed.isdisjoint(sides):
                continue
            try:
                manifest = setup(mission_lvl, script)
            except (OSError, ValueError, RuntimeError) as error:
                problems.append(f"{script}: its effects setup could not be recorded ({error})")
                continue
            if plan["common"] or not changed.isdisjoint(mission_assets(manifest, map_id)["sides"]):
                pending.setdefault(map_id, []).append(manifest)
    return pending


def unread_sides(replaced, base, *needed):
    """The replaced armies no battle reads: none the library prepared for the game's missions and none
    a mission this run records names (an alternative copy a mod's own tool swaps in, a menu army).
    Preparing one would write files nothing loads."""
    return sorted(side for side in replaced
                  if not library_requested_units(base, side) and not any(side in names for names in needed))


def sides_to_prepare(base, addon, game, own, replaced):
    """The armies this run prepares, each with the names it asks for, and the replaced ones no battle
    reads. `addon` and `game` are what the add-ons' missions and the changed ones of the game ask for. An
    army that is not the add-ons' own (`own`) stands in for the library's in every battle, so it is only
    prepared when replaced or when the library lacks a name, and then keeps all the library's names."""
    unread = unread_sides(replaced, base, addon, game)
    wanted = replaced.difference(unread)
    for asked in (addon, game):
        wanted |= {side for side, names in asked.items()
                   if side in own or side in replaced or library_lacks(base, side, names)}
    found = {}
    for side in sorted(wanted):
        kept = [] if side in own and side not in replaced else library_requested_units(base, side)
        asked = [clean_unit_name(name) for name in [*addon.get(side, []), *game.get(side, [])]]
        found[side] = list(dict.fromkeys(filter(None, [*kept, *asked])))
    return found, unread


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
    interface_files = []
    companion = Path(interface_addon) if interface_addon else None

    for target, path in sorted(replaces.items()):
        parts = target.split("/")
        # Detection also lists companion files as replacement targets. Only
        # classify those exact files here. An unrelated map may use HUD as
        # its folder name, or a localization patch may share a font name.
        source = Path(path)
        if companion and source.parent.parent == companion:
            folder = source.parent.name.lower()
            if folder == "hud" and target == f"hud/{source.name.lower()}" and target.endswith(".lvl"):
                hud = True
                interface_files.append(target)
                continue
            if source.name.lower() == target and (
                (folder == "fonts" and target in ("arialblack_default.lvl", "arialblack_2k.lvl", "arialblack_4k.lvl"))
                or (folder == "_lvl_premunge" and target in ("noawardweapons.lvl", "tatmusicfix.lvl"))
            ):
                interface_files.append(target)
                continue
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
        "interface_files": interface_files,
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


def _patterns(entries):
    """How many entries each mission name pattern has."""
    return Counter(str(entry.get("mapluafile")).lower() for entry in entries)


def _touched_entries(before, after):
    """The entries of a mission list an add-on put there: (those it changed, those it added). A changed
    entry stands for one the shell had, so it still names the game's own missions beside the new ones."""
    before, left = _table_rows(before), _table_rows(after)
    room = _patterns(before)
    for entry in before:
        if entry in left:
            left.remove(entry)
            room[str(entry.get("mapluafile")).lower()] -= 1
    changed, added = [], []
    for entry in left:
        pattern = str(entry.get("mapluafile")).lower()
        if room[pattern] > 0:
            room[pattern] -= 1
            changed.append(entry)
        else:
            added.append(entry)
    return changed, added


def _script_archives(root):
    """The archives in an add-on's own folder, beside its missions, that hold scripts."""
    from zero_scripts2 import script_index
    found = []
    for path in sorted(root.iterdir(), key=lambda p: p.name.lower()):
        if (path.suffix.lower() == ".lvl" and path.name.lower() != "mission.lvl" and path.is_file()
                and path.stat().st_size <= MAX_SCRIPT_ARCHIVE):
            try:
                if script_index(path.read_bytes()):
                    found.append(path)
            except (OSError, ValueError, IndexError, struct.error):
                continue
    return found


def _addon_files(add_ons, game_files=()):
    """What an add-on's script can find: the game's files, and each add-on's as it spells them from there."""
    return sorted({*game_files, *(f"../../addon/{add_on.name}/{path.relative_to(add_on.folder).as_posix()}".lower()
                                  for add_on in add_ons for path in add_on.folder.rglob("*") if path.is_file())})


def _own_modes(modes, entries, wanted):
    """`modes`, and a mode for each `mode_<name>_<era>` flag no shell we know names whose mission is one of
    `wanted`: a patched shell can have modes of its own, and the add-on brings a mission for it."""
    known = {mode.get("key") for mode in modes}
    found = []
    for entry in entries:
        pattern = str(entry.get("mapluafile"))
        for flag in entry:
            match = re.fullmatch(r"(mode_([A-Za-z0-9]+))_([A-Za-z0-9])", flag)
            if not match or not entry[flag] or match[1] in known or pattern.count("%s") != 2 or pattern.count("%") != 2:
                continue
            key, subst, era = match.groups()
            if (pattern % (era, subst)).lower() in wanted:
                known.add(key)
                found.append({"key": key, "subst": subst, "showstr": f"modename.name.{subst}",
                              "descstr": f"modename.description.{subst}"})
    return [*modes, *found]


def _unlisted_missions(scripts, names, entries, touched):
    """Rows for declared missions no list names, such as one of a mode only a patched shell lists, read from the
    name: the map's, an era and a mode. A map whose entry the add-on wrote lists what the add-on means it to."""
    written = {str(entry.get("mapluafile")).lower() for kind in touched for entry in kind}
    modes = {mode["subst"].lower(): mode["key"] for mode in names["gMapModes"]}
    made = []
    for entry in entries:
        pattern = str(entry.get("mapluafile")).lower()
        if pattern in written or not pattern.endswith("%s_%s"):
            continue
        for script in sorted(scripts):
            match = re.fullmatch(re.escape(pattern[:-5]) + r"([a-z0-9])_([a-z0-9]+)", script)
            if match and match[2] in modes:
                made.append({"mapluafile": pattern, f"era_{match[1]}": 1, f"{modes[match[2]]}_{match[1]}": 1,
                             **({"change": entry["change"]} if "change" in entry else {})})
    return list_missions({**names, ADDON_LISTS[0]: made, ADDON_LISTS[1]: []})


def addon_missions(add_on, tables, game_scripts=(), *, shell=None, add_ons=(), game_files=()):
    """The missions one add-on offers, as list_missions rows, and the reasons others are left out. Its addme
    script runs against the lists `shell` declares, after those of the mod's other `add_ons` before it by name,
    as the game runs them. Its missions are the ones its mission.lvl holds and it declares with
    AddDownloadableContent, whether it lists them, the game does (its own version of one of the game's) or no list
    does. One that declares nothing offers those of the entries it adds, and those it adds to an entry of the
    game's (`game_scripts` are the missions the game lists and holds). A mission of an entry that is not its own
    says so (`extends`)."""
    from zero_scripts2 import script_index
    add_ons = sorted({a.name: a for a in (*add_ons, add_on)}.values(), key=lambda a: a.name)
    with tempfile.TemporaryDirectory(prefix="addme-") as folder:
        present = Path(folder) / "present-files.json"
        present.write_text(json.dumps(_addon_files(add_ons, game_files)), encoding="utf-8")
        listing = read_addon_listing(add_on.script, shell=shell, present_files=present,
                                     earlier=[a.script for a in add_ons if a.name < add_on.name],
                                     scripts=[path for a in add_ons for path in _script_archives(a.root)])
    before, lists = listing.get("before") or {}, listing["lists"]
    declared = set()
    for call in (listing.get("calls") or {}).get("calls") or []:
        args = call.get("args") or []
        if call.get("name") == "AddDownloadableContent" and len(args) >= 2 and isinstance(args[1], str):
            declared.add(args[1].lower())
    archive = child(add_on.root, "mission.lvl")
    held = script_index(archive.read_bytes()) if archive else {}
    rows, problems = [], []
    if listing.get("error"):
        problems.append(f"{add_on.name}: its addme script stopped early ({listing['error']})")
    # Some add-ons use dedicated scripts for smaller multiplayer battles.
    # Preserve the single-player list's order and labels for shared scripts.
    single, multi = ADDON_LISTS
    touched = {name: _touched_entries(before.get(name), lists.get(name)) for name in ADDON_LISTS}
    # The add-on may bring modes and eras of its own.
    names = with_extended_tables({key: _table_rows(lists.get(key)) or tables.get(key) for key in LIST_GLOBALS[2:]})
    names["gMapModes"] = _own_modes(names["gMapModes"], [e for kinds in touched.values() for k in kinds for e in k],
                                    declared.intersection(held))

    def missions(entries):
        return list_missions({**names, **{name: entries(name) for name in ADDON_LISTS}})

    listed = {row["script"] for row in missions(lambda name: _table_rows(before.get(name)))}
    added = {row["script"] for row in missions(lambda name: touched[name][1])}
    offered = missions(lambda name: touched[name][1] + touched[name][0])
    # An add-on's own version of a battle the game lists: it declares it and leaves the list as it is.
    known = {row["script"] for row in offered}
    offered += [row for row in missions(lambda name: _table_rows(lists.get(name)))
                if row["script"] in declared and row["script"] in held and row["script"] not in known]
    offered += _unlisted_missions(declared.intersection(held) - {row["script"] for row in offered},
                                  names, _table_rows(lists.get(single)), touched[single])
    for row in offered:
        script = row["script"]
        if script not in held:
            if script not in listed and script not in game_scripts:
                problems.append(f"{script}: listed by {add_on.name} but not in its mission.lvl")
        elif script in declared or (not declared and (script in added or script not in game_scripts)):
            rows.append({**row, "addOn": add_on.name, **({} if script in added else {"extends": True})})
    return rows, problems


def read_path(spelling, own_root, game_lvl_pc):
    """The file a mission's read spelling (zero_mission2.read_spelling) names: "dc:..." in its own add-on's
    folder, "addon:<id>/..." in that add-on's (the mod's or an installed one), anything else in the game's
    (the virtual one with the mod's replacements, in a mod's run). None when it is not there."""
    from zero_mission2 import plain_spelling
    if spelling.startswith("dc:"):
        base = own_root
    elif spelling.startswith("addon:"):
        name = zero_addon.addon_owner(spelling[6:].partition("/")[0])
        base = next((a.root for a in zero_addon.add_ons(game_lvl_pc) if a.name.lower() == name), None)
    else:
        base = game_lvl_pc
    parts = [part for part in plain_spelling(spelling).split("/") if part]
    found = child(base, *parts) if base is not None and parts else None
    return found if found and found.is_file() else None


def _world_groups(map_id, entries):
    """Only missions with the same script source and sky can share a prepared map.
    Relative dc: reads are scoped to the archive's add-on, even with identical spellings."""
    from zero_mission2 import plain_spelling, sky_read, world_reads
    scopes = {}
    # Keep the original id for the game's shell, regardless of add-on discovery order.
    for entry in sorted(entries, key=lambda e: bool(e[0].get("addOn"))):
        row, manifest, root, archive = entry
        owner = row.get("addOn")
        scope = (archive, root, owner, sky_read(manifest, owner))
        # Some add-ons call their army folder SIDES or Entity. A direct read there
        # is scoped by _entity_sides, never a second world for this map.
        worlds = [(path, names) for path, names in world_reads(manifest, owner)
                  if not (path.startswith(("dc:", "addon:")) and plain_spelling(path).startswith(("sides/", "entity/")))]
        scopes.setdefault(scope, []).append((entry, worlds))

    convention = f"{map_id[:3]}/{map_id}.lvl"
    for reads in scopes.values():
        common = [s for s, _ in reads[0][1] if all(any(s == t for t, _ in found) for _, found in reads[1:])]
        if common:
            yield next((s for s in common if plain_spelling(s) == convention), common[0]), reads
        else:
            by_first = {}
            for entry, found in reads:
                by_first.setdefault(found[0][0] if found else None, []).append((entry, found))
            yield from by_first.items()


def _library_bare_parts(groups):
    """Stock surfaces whose missing images a mod export would mark differently."""
    return [(name, index, part) for name, parts in groups.items() for index, part in enumerate(parts)
            if part.get("texture") == "" and part.get("material", {}).get("textureMode") == "missing"]


def _library_bare_prop_parts(folder):
    try:
        return _library_bare_parts(json.loads((folder / "props.json").read_bytes())["models"])
    except (AttributeError, KeyError, OSError, TypeError, ValueError):
        return []


def _library_bounds(map_id, world):
    """An invalid shared flight volume cannot safely be combined with another mission."""
    bounds = world.get("wireBounds")
    if bounds is None:
        return None

    def point(values):
        return (isinstance(values, list) and len(values) == 3
                and all(type(v) in (int, float) and abs(v) <= sys.float_info.max for v in values))

    if (not isinstance(bounds, dict) or not point(bounds.get("min")) or not point(bounds.get("max"))
            or any(lo > hi for lo, hi in zip(bounds["min"], bounds["max"]))):
        raise ValueError(f"Invalid map bounds for {map_id}. Prepare the Battlefront II game data again.")
    return bounds


def _library_image_aliases(folder, world):
    """Recognize the map's original scoped images even if a mod reads fewer sides."""
    aliases = {}
    for key, path in world.get("textures", {}).items():
        if re.fullmatch(r"bfe_model_image_[0-9]+", key) and path == f"textures/{key}.png":
            png = folder / path
            if png.is_file():
                aliases[key] = zero_mod_resume.digest(png)
    return aliases


def library_world_entries(base, maps):
    """World resources needed by the library's missions even when an added mission never requests them."""
    result = {}
    for map_id in maps:
        folder = base / "maps" / map_id
        try:
            world = json.loads((folder / "map.json").read_bytes())
            classes = world["classes"]
        except (KeyError, OSError, TypeError, ValueError):
            continue
        if isinstance(classes, dict):
            sections = [world, *world.get("layers", {}).values()]
            script_props = {obj["name"].lower() for section in sections
                            for obj in section.get("placedObjects", []) if obj.get("scriptProp")}
            # Only worlds without terrain promote ordinary props from script
            # constants. An instance in a named layer can change the pack too.
            props = set()
            if not (folder / "terrain_collision.bin").is_file():
                props = {obj["name"].lower() for section in sections for obj in section.get("instances", [])
                         if classes.get(obj["class"].lower(), {}).get("base") == "prop"}
            result[map_id] = {
                "libraryScriptProps": sorted(script_props),
                "libraryOtherProps": sorted(props - script_props),
                "libraryBarePropParts": _library_bare_prop_parts(folder),
                "libraryBareWorldParts": _library_bare_parts({
                    "": world.get("meshes", []),
                    **{key: layer.get("meshes", []) for key, layer in world.get("layers", {}).items()},
                }),
                "librarySkySource": (world.get("skySource") or "").lower().replace("\\", "/"),
                "libraryBounds": _library_bounds(map_id, world),
                "libraryImageAliases": _library_image_aliases(folder, world),
                "libraryLayerNames": sorted(name for key, name in world.get("layerIndex", {}).items() if name != key),
                "libraryAsteroids": sorted(name.lower() for name, cls in classes.items()
                                           if isinstance(cls, dict) and str(cls.get("base")).lower() == "asteroid"),
            }
    return result


def _shared_world_reads(members, game_lvl_pc):
    """Resolved shared archives, keeping add-on scope even when names match the game."""
    from zero_mission2 import plain_spelling, read_spelling

    shared = {}
    for (row, manifest, root, _), _ in members:
        for call in manifest.get("calls", []):
            if call.get("name", call.get("function")) != "ReadDataFile":
                continue
            args = call.get("args") or []
            if not args or not isinstance(args[0], str):
                continue
            source = read_spelling(args[0], row.get("addOn"))
            if plain_spelling(source) in ("core/ingame.lvl", "core/common.lvl") and source not in shared:
                if path := read_path(source, root, game_lvl_pc):
                    shared[source] = path.as_posix()
    return shared


def _needs_own_geometry(map_id, archive, members, library, primary, sky, shared):
    """A new sky, archive, flight volume or live object can change the entire map."""
    from extract_swbf2 import _manifest_asteroid_requests, _space_script_props, _update_manifest_flight_bounds
    from zero_scripts2 import script_chain, script_index

    # Only a requested sub-archive is drawn. Omitting the stock sky
    # changes the geometry just as selecting a different planet does.
    source = f"{sky[0]};{sky[1]}" if sky and sky[1] else ""
    if source != library.get("librarySkySource", ""):
        return True
    if any(spelling != primary for _, worlds in members for spelling, _ in worlds):
        return True
    if any(key.startswith(("dc:", "addon:")) for key in shared):
        return True
    manifests = [entry[1] for entry, _ in members]
    # A mission that expands the playable area needs its own map. Reusing
    # the stock key would change the position encoding for other missions.
    if bounds := library.get("libraryBounds"):
        limits = [bounds["min"].copy(), bounds["max"].copy()]
        for manifest in manifests:
            _update_manifest_flight_bounds(limits, manifest)
        if limits != [bounds["min"], bounds["max"]]:
            return True
    if set(_manifest_asteroid_requests(manifests)).difference(library.get("libraryAsteroids", ())):
        return True
    candidates = library.get("libraryOtherProps")
    if not candidates:
        return False
    try:
        # A world group shares one mission archive, including optional loads.
        index = script_index(Path(archive).read_bytes())
        chains = ((m, script_chain(map_id, m, index)) for m in manifests if m.get("script"))
        return not _space_script_props(chains).isdisjoint(candidates)
    except (OSError, ValueError):
        # The map step reports missing archives and invalid recording traces.
        return False


def _own_map_suffix(letter, members):
    """What a map split from one of the game's is called after its name: the era's letter, and for battles an
    add-on gives a map the game lists, the add-on too, so that two mods extending the same map keep both."""
    add_on = next((row["addOn"] for (row, *_), _ in members if row.get("extends")), None)
    if add_on is None:
        return letter
    plain = re.fullmatch(r"[a-z0-9]{1,8}", add_on)
    return letter + (add_on if plain else hashlib.sha256(add_on.encode()).hexdigest()[:8])


def world_plans(missions, game_lvl_pc, reserved=(), *, library_entries=None):
    """Plan each (row, manifest, add-on root, mission.lvl) before assigning map steps.
    Split distinct worlds, skies and mission archives under unused map ids. Keep the
    authored script and display name via nameOf. Return plans, moves by script and problems."""
    from zero_mission2 import plain_spelling as plain, sky_read
    plans, moved, problems = {}, {}, []
    by_map = {}
    for entry in missions:
        by_map.setdefault(entry[0]["map"], []).append(entry)
    taken = set(by_map).union(reserved)

    for map_id, entries in by_map.items():
        for primary, members in _world_groups(map_id, entries):
            row, manifest, root, archive = members[0][0]
            key = map_id
            # An add-on sharing a library world normally adds just its missions.
            # New live objects need a separate map like a distinct world,
            # keeping the authored script archive and leaving stock intact.
            library = (library_entries or {}).get(map_id)
            canonical = f"{map_id[:3]}/{map_id}.lvl"
            # With no explicit read, map_archive already prefers this game file.
            if library is not None and primary is None and read_path(canonical, None, game_lvl_pc):
                primary = canonical
            uses_library = library is not None and primary == canonical
            sky = sky_read(manifest, row.get("addOn"))
            shared = _shared_world_reads(members, game_lvl_pc)
            # A replacement script already covers the original missions. Only
            # additional missions need a new key for extra live geometry.
            if key in plans or (uses_library and row.get("addOn") and
                                _needs_own_geometry(map_id, archive, members, library, primary, sky, shared)):
                script = row["script"]
                letter = script[len(map_id)] if script.startswith(map_id) and len(script) > len(map_id) else "x"
                letter = _own_map_suffix(letter, members)
                suffix, n = letter, 2
                while True:
                    key = map_id[:32 - len(suffix)] + suffix
                    if key not in taken:
                        break
                    suffix, n = f"{letter}{n}", n + 1
                taken.add(key)
                for (member, _, _, _), _ in members:
                    moved[member["script"]] = key
            # Even a missing world must not let another archive own this selection.
            plan = plans[key] = {"worlds": [], "sky": None, "mission": Path(archive).as_posix()}
            if key != map_id:
                plan["nameOf"] = map_id
                if uses_library:
                    plan["libraryLayerNames"] = library.get("libraryLayerNames", [])
            elif uses_library:
                plan.update(library)
            if primary is None:
                continue
            worlds, keys = [], set()
            for spelling in dict.fromkeys([primary] + [s for _, found in members for s, _ in found]):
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
                if row.get("addOn"):
                    plan["missingWorld"] = primary
                continue
            plan["worlds"] = worlds
            if row.get("addOn"):
                plan["addOn"] = row["addOn"]
            if sky and (path := read_path(sky[0], root, game_lvl_pc)):
                plan["sky"] = {"read": sky[0], "path": path.as_posix()}
            if shared:
                plan["shared"] = list(dict.fromkeys(shared.values()))
    return plans, moved, problems


def sky_replaced_maps(replaces, maps):
    """The maps of `maps` whose battles read a space sky the mod replaces: every one of the sky's folder, as
    every space battle of the game reads SPA\\spa_sky.lvl."""
    folders = {target.partition("/")[0] for target in replaces if target.partition("/")[2] == SKY_ARCHIVE}
    return sorted(map_id for map_id in maps if map_id[:3] in folders)


def _addon_side_read(call):
    """Read the owner separately. A mission can name a different add-on's side."""
    from zero_mission2 import read_spelling
    args = call.get("args") or []
    if call.get("name", call.get("function")) != "ReadDataFile" or not args or not isinstance(args[0], str):
        return None
    path = read_spelling(args[0])
    parts = path[3:].split("/") if path.startswith("dc:") else []
    if len(parts) == 2 and parts[0] == "side" and parts[1].endswith(".lvl"):
        _, owner = zero_addon.normalize_addon_path(args[0].split(";", 1)[0])
        return owner, parts[1][:-4]
    return None


def _addon_side_reads(manifest):
    return filter(None, map(_addon_side_read, (manifest or {}).get("calls", [])))


def dc_sides(manifest):
    """The armies a mission reads from add-on folders, lower case."""
    return {side for _, side in _addon_side_reads(manifest)}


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
    """Constants used by setup scripts. A loaded helper can supply the
    filenames for a random choice or perform the read on its caller's behalf."""
    from zero_scripts2 import identifier_constants, script_index
    choices = {}
    for script, body in script_index(archive.read_bytes()).items():
        if body and body.startswith(b"\x1bLua\x50\x01\x04\x04"):
            names = dict.fromkeys(identifier_constants(body))
            # As in identifier_constants, require a Lua string tag, stored
            # length and terminator. Do not interpret expressions or paths
            # assembled at runtime.
            for size, literal in re.findall(rb"\x04(.{4})([ -~]{1,512})\x00", body, re.DOTALL):
                if b"." in literal and int.from_bytes(size, "little") == len(literal) + 1:
                    names[literal.decode("ascii").strip().replace("\\", "/").lstrip("/").lower()] = None
            if names:
                choices[script] = tuple(names)
    return choices


def _loaded_choices(manifest, scripts):
    loaded = [scripts[name] for name in dict.fromkeys(n.lower() for n in manifest.get("loaded_scripts") or ())
              if name in scripts]
    return loaded if any("random" in group for group in loaded) else []


def _army_file(owner, path):
    """Resolve only paths inside the specified add-on's data folder."""
    source = child(owner.root, *path.split("/"))
    if source and source.is_file():
        if not source.resolve().is_relative_to(owner.root.resolve()):
            raise ValueError(f"{owner.name}: the army {path} is outside its add-on folder")
        return source
    return None


def _army_choices(side, cache):
    """Index only entity names and package memberships, once per army."""
    from ucfb import child as field, chunks, cstr_at, named_subarchives, root_section
    key = side.resolve()
    if key not in cache:
        classes, packages = set(), {}
        if side.stat().st_size:
            with side.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
                root = root_section(data)
                if root:
                    for package, begin, end in [(None, *root), *named_subarchives(data)]:
                        names = {cstr_at(data, *typ).lower() for tag, b, e in chunks(data, begin, end)
                                 if tag == b"entc" and (typ := field(data, b, e, b"TYPE"))}
                        classes.update(names)
                        if package is not None:
                            packages.setdefault(package, set()).update(names)
        cache[key] = classes, packages
    return cache[key]


def _held_choices(names, classes, packages):
    """A random request can name a class or a package, even one holding only models."""
    from zero_hash import fnv1a
    return [name for name in names if re.fullmatch(r"[a-z0-9_]{1,128}", name)
            and (name in classes or fnv1a(name) in packages)]


def _declared_units(manifest):
    """Unit names explicitly assigned to a team by the recorded setup, in order."""
    declared = {}
    for call in manifest["calls"]:
        args = call["args"]
        if call["name"] in ("AddUnitClass", "SetHeroClass") and len(args) > 1:
            name = clean_unit_name(args[1])
            if re.fullmatch(r"[a-z0-9_]{1,128}", name):
                declared[name] = None
    return declared


def _army_members(requests, classes, packages, declared):
    """Identify an army by its units. The same package can also include a
    mine, remote droid or common parent used by the opposing army."""
    from zero_hash import fnv1a

    members = set() if requests else set(classes)
    for name in requests:
        members.update(packages.get(fnv1a(name), ()))
        if name in classes:
            members.add(name)
    # Prefer the actual roster or explicitly requested classes. Retain the
    # package-only evidence when the setup declares its roster elsewhere.
    units = members.intersection(declared)
    units.update(classes.intersection(requests))
    return units or members


def _include_random_files(manifest, scripts, add_on, owners, side_classes, queried, *, active_lvl_pc=None):
    """Collect alternatives anchored by a real read in the loaded scripts.
    If archives supply the same class, keep their source paths so the live
    setup can choose its own archive after side names have been scoped."""
    from zero_hash import fnv1a
    from zero_mission2 import data_files, read_spelling

    groups = _loaded_choices(manifest, scripts)
    if not groups:
        return manifest
    def army(owner, path, spelling):
        # Match the sanitizer's precedence in both recording orders. A
        # plain SIDE read prefers the game, dc:SIDE prefers the add-on.
        # Only simple local names may fall back across the two roots.
        local = owner is add_on and active_lvl_pc is not None
        if local and re.fullmatch(r"side/[a-z0-9_-]{1,64}\.lvl", path):
            stock = child(active_lvl_pc, *path.split("/"))
            if stock and stock.is_file():
                return stock if spelling == path else _army_file(owner, path) or stock
        return _army_file(owner, path)

    probes = any("scriptcb_isfileexist" in group for group in groups)
    declared = _declared_units(manifest)
    selected, claimed = {}, {}
    for call in manifest["calls"]:
        if call["name"] == "ReadDataFile":
            path, names = next(data_files({"calls": [call]}))
            if path.lstrip("/").startswith(("side/", "sides/", "entity/")):
                spelling = read_spelling(call["args"][0], add_on.name)
                if not names or spelling not in selected:
                    selected[spelling] = dict.fromkeys(names)
                elif selected[spelling]:
                    selected[spelling].update(dict.fromkeys(names))
                claimed.setdefault(spelling, set()).update(names)
    observed = frozenset(selected)
    calls = list(manifest["calls"])
    checked = set()
    alternatives = {}
    for group in groups:
        literals = [s for s in group if "." in s]
        if probes:
            queried.update(literals)
        sides = []
        for literal in literals:
            raw, _, suffix = literal.partition(";")
            _, explicit = zero_addon.normalize_addon_path(raw)
            path = read_spelling(raw)
            if re.fullmatch(r"dc:(?:sides?|entity)/(?:[a-z0-9_ -]+/)*[a-z0-9_-]+\.lvl", path):
                sides.append((literal, read_spelling(raw, add_on.name), path[3:], explicit, suffix))
            elif active_lvl_pc is not None and re.fullmatch(r"side/[a-z0-9_-]{1,64}\.lvl", path):
                sides.append((literal, path, path, None, suffix))
        anchors = observed.intersection(spelling for _, spelling, *_ in sides)
        if not anchors:
            continue
        # The path list and the class list may be constants of different
        # loaded helpers. Link them only by a name the mission requested.
        common = dict.fromkeys(name for key, names in selected.items() if key in anchors for name in names)
        candidates = dict.fromkeys([*group, *common])
        for names in groups:
            if common.keys() & names:
                candidates.update(dict.fromkeys(names))
        # A package can supply classes under names other than its own.
        # Reserve these too before checking the alternative archives.
        for _, spelling, path, explicit, _ in sides:
            if spelling in observed and spelling not in checked:
                owner = owners.get(explicit) if explicit else add_on
                source = army(owner, path, spelling) if owner else None
                if source:
                    classes, packages = _army_choices(source, side_classes)
                    claimed[spelling] = _army_members(selected[spelling], classes, packages, declared)
                checked.add(spelling)
        whole_anchors = [key for key in anchors if not selected[key]]
        for literal, spelling, path, explicit, suffix in sides:
            if spelling in selected and (not suffix or not selected[spelling] or suffix in selected[spelling]):
                continue
            owner = owners.get(explicit) if explicit else add_on
            if not owner or (suffix and not re.fullmatch(r"[a-z0-9_]{1,128}", suffix)):
                continue
            checked.add(spelling)
            if len(checked - observed) > 32:
                raise ValueError("more than 32 alternate army files in one setup")
            source = army(owner, path, spelling)
            if not source:
                continue
            classes, packages = _army_choices(source, side_classes)
            # For ReadDataFile(file, class) the common class argument can
            # live in the caller, separate from the filenames in a helper.
            # A whole-file read stays whole even when only a hero is
            # mentioned here and another helper supplies the roster. Two
            # legions need not share any class names. In a mixed group,
            # keep a linked named request specific to its own packages.
            whole = not suffix and bool(whole_anchors) and (
                any(not claimed[key].isdisjoint(classes) for key in whole_anchors)
                or not _held_choices(common, classes, packages)
            )
            requests = [] if whole else [suffix] if suffix else _held_choices(candidates, classes, packages)
            if not whole and not requests:
                continue
            members = _army_members(requests, classes, packages, declared)
            if not members and not any(fnv1a(name) in packages for name in requests):
                continue
            overlaps = {}
            for other, names in claimed.items():
                if other != spelling:
                    for name in names.intersection(members):
                        overlaps.setdefault(name, set()).add(alternatives.get(other, other))
            if overlaps:
                # Without a declared roster, whole files may share equipment.
                # Only names unique to one army can identify its replacement.
                sources = {next(iter(slots)) for slots in overlaps.values() if len(slots) == 1}
                if spelling in observed or len(sources) != 1 or not sources <= anchors:
                    continue
                # A disjoint bonus army can load alongside either variant.
                # Only a real class conflict makes this a replacement.
                alternatives[spelling], = sources
            claimed.setdefault(spelling, set()).update(members)
            selected.setdefault(spelling, {}).update(dict.fromkeys(requests))
            calls.append({"name": "ReadDataFile", "args": [literal] if suffix else [literal, *requests]})
    choices = {**alternatives, **{anchor: anchor for anchor in alternatives.values()}}
    if choices:
        for i, call in enumerate(calls):
            if call["name"] == "ReadDataFile":
                raw = call["args"][0]
                source = read_spelling(raw, add_on.name)
                if source in choices:
                    calls[i] = {**call, "_sideChoice": (choices[source], source, raw)}
    return {**manifest, "calls": calls}


class _SideRequests:
    """A request belongs to its archive. An alternative supplying the
    same class must prepare it too, while independent sides keep priority."""

    def __init__(self, manifest):
        from zero_mission2 import data_files
        self.owners = {}
        self.variants = {}
        for group in manifest.get("sideReads", []):
            names = set(group["paths"].values())
            self.variants.update(dict.fromkeys(names, names))
        for path, names in data_files(manifest):
            if path.startswith("side/"):
                self.add(path[5:].removesuffix(".lvl"), names)

    def add(self, side, names):
        for name in names:
            self.owners.setdefault(name, set()).add(side)

    def needed(self, side, name):
        owners = self.owners.get(name)
        return not owners or (side not in owners and owners.issubset(self.variants.get(side, ())))


def _include_random_units(manifest, scripts, side_dir, side_classes):
    """The recorder sees one roll. A different seed can choose another class in the same script.
    Append only alternatives that the add-on army itself defines, after its recorded requests."""
    from zero_mission2 import data_files, read_spelling
    choices = _loaded_choices(manifest, scripts)
    if not choices:
        return manifest
    reserved = _SideRequests(manifest)
    calls = []
    for call in manifest["calls"]:
        args = call["args"]
        if call["name"] == "ReadDataFile" and args:
            path = read_spelling(args[0])
            if re.fullmatch(r"dc:side/[a-z0-9_-]+\.lvl", path):
                _, requested = next(data_files({"calls": [call]}))
                side = side_dir / path.split("/")[1]
                candidates = dict.fromkeys(name for group in choices
                                           if any(s.rpartition(";")[2] in requested for s in group)
                                           for name in group if "." not in name and reserved.needed(side.stem, name))
                if candidates and side.is_file():
                    extra = _held_choices(candidates, *_army_choices(side, side_classes))
                    if extra:
                        reserved.add(side.stem, extra)
                        call = {**call, "args": [*args, *extra]}
        calls.append(call)
    return {**manifest, "calls": calls}


def _include_declared_units(manifest, side_dir):
    """A side can keep soldiers in its root or group several in a package
    named for just one of them. Retain roster names only from sections
    already loaded by the mission. Never open a new package by class name."""
    from ucfb import root_section
    from zero_mission2 import data_files, read_spelling
    from zero_swbf2 import package_sections, read_all_classes

    declared = _declared_units(manifest)
    if not declared:
        return manifest
    reserved = _SideRequests(manifest)
    calls = list(manifest["calls"])
    for i, call in enumerate(calls):
        if call["name"] != "ReadDataFile":
            continue
        args = call["args"]
        path = read_spelling(args[0])
        if not re.fullmatch(r"dc:side/[a-z0-9_-]+\.lvl", path):
            continue
        side = side_dir / path.split("/")[1]
        _, requested = next(data_files({"calls": [call]}))
        missing = [name for name in declared if reserved.needed(side.stem, name)]
        # An unqualified read already selects every unit in this archive.
        if not requested or not missing or not side.is_file() or not side.stat().st_size:
            continue
        with side.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
            if not root_section(data):
                continue  # The side step reports malformed archives.
            loaded = set(package_sections(data, requested))
            own = {name.lower() for name in read_all_classes(data, loaded)["entc"]}
            extra = [name for name in missing if name in own]
            # Check the whole group in one pass. Only a name that would
            # select another section needs an individual check.
            if extra and not set(package_sections(data, extra)) <= loaded:
                extra = [name for name in extra if set(package_sections(data, [name])) <= loaded]
        if extra:
            calls[i] = {**call, "args": [*args, *extra]}
            reserved.add(side.stem, extra)
    return {**manifest, "calls": calls}


def _entity_sides(manifest, add_on, owners, joined):
    """Give nested Entity and SIDE reads ordinary scoped side names.
    Missions of another add-on can request exactly the same archive."""
    from zero_mission2 import read_spelling

    calls, choices = [], {}
    for call in manifest.get("calls", []):
        args = call.get("args") or []
        if call.get("name", call.get("function")) == "ReadDataFile" and args and isinstance(args[0], str):
            raw, sep, suffix = args[0].partition(";")
            _, explicit = zero_addon.normalize_addon_path(raw)
            match = re.fullmatch(r"dc:(entity|sides?)/(?:([a-z0-9_ -]+(?:/[a-z0-9_ -]+)*)/)?([a-z0-9_-]+)\.lvl",
                                 read_spelling(raw))
            owner = owners.get(explicit) if explicit else add_on
            if match and owner and (match[2] or match[1] != "side"):
                folder, group, side = match.groups()
                source = _army_file(owner, read_spelling(raw)[3:])
                if source:
                    key = hashlib.sha256(f"{owner.name}/{group or ''}".encode()).hexdigest()[:16]
                    target = f"{folder}_{key}__{side}"
                    if len(target) > 64:  # The content fingerprint accepts side IDs of at most 64 bytes.
                        target = f"{folder}_" + hashlib.sha256(target.encode()).hexdigest()[:32]
                    destination = joined / f"{target}.lvl"
                    if not destination.exists():
                        _link_or_copy(source, destination)
                    call = {**call, "args": [f"dc:SIDE/{target}.lvl{sep}{suffix}", *args[1:]]}
            if "_sideChoice" in call:
                call = dict(call)
                anchor, source, original = call.pop("_sideChoice")
                side = re.fullmatch(r"(?:dc:)?side/([a-z0-9_-]{1,64})\.lvl", read_spelling(call["args"][0]))
                if not side:
                    raise ValueError(f"no prepared army for {original}")
                choice = choices.setdefault(anchor, {"paths": {}})
                if anchor == source:
                    choice["recorded"] = side[1]
                choice["paths"][original.partition(";")[0].strip().replace("\\", "/").lower()] = side[1]
        calls.append(call)
    # The sanitizer may have dropped the recorded file as missing or
    # resolved two aliases to one archive. A lone survivor is an ordinary
    # side. Keep the other choices selectable when a valid seed uses them.
    groups = []
    for choice in choices.values():
        paths = choice["paths"]
        if len(set(paths.values())) >= 2:
            choice.setdefault("recorded", next(iter(paths.values())))
            groups.append(choice)
    if groups:
        return {**manifest, "calls": calls, "sideReads": groups}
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


def _readable_addon_sides(manifest, add_on, owners, game, problems):
    """Drop damaged local SIDE reads before the army is linked or scheduled.
    Leave ordinary stock fallbacks to the manifest sanitizer."""
    from prepare_check import archive_problem
    kept = []
    for call in manifest["calls"]:
        read = _addon_side_read(call)
        if read:
            explicit, side = read
            owner = owners.get(explicit) if explicit else add_on
            path = child(owner.root, "side", f"{side}.lvl") if owner else None
            if path and archive_problem(path, game):
                problems.append(f"{manifest['script']}: skipped unreadable army file {call['args'][0]}")
                continue
            if explicit and not path and owner != add_on:
                problems.append(f"{manifest['script']}: skipped missing army file {call['args'][0]}")
                continue
        kept.append(call)
    return {**manifest, "calls": kept}


def _sanitize_addon_manifest(manifest, add_on, active_lvl_pc, scoped_sides, problems, all_scopes=None, game_scopes=None):
    """Rewrite an add-on mission manifest's ReadDataFile requests so relative add-on paths
    use `dc:`, colliding per-addon sides resolve to their isolated `<addon>__<side>` archives,
    and missing optional dc: archives fall back to stock or are dropped cleanly. Explicit reads of
    another add-on keep its own side id. A game army named in `game_scopes` is read from the add-on's own
    copy of it. Other file types retain their original paths."""
    new_calls = []
    for call in (manifest or {}).get("calls", []):
        args = call.get("args") or []
        if call.get("name", call.get("function")) != "ReadDataFile" or not args or not isinstance(args[0], str):
            new_calls.append(call)
            continue
        raw_path = args[0]
        path_part, sep, suffix = raw_path.partition(";")
        norm, explicit_addon = zero_addon.normalize_addon_path(path_part)
        if zero_addon.is_sound_request(raw_path):
            from prepare_check import archive_problem, sound_bank
            path = sound_bank(raw_path, add_on.root, active_lvl_pc, SWBF2)
            if archive_problem(path, active_lvl_pc):
                problems.append(f"{manifest['script']}: skipped missing or unreadable sound file {raw_path}")
                continue
        if explicit_addon is not None and explicit_addon != add_on.name:
            match = re.fullmatch(r"dc:side/([^/]+)\.lvl", norm.lower())
            target = (all_scopes or {}).get(explicit_addon, {}).get(match[1]) if match else None
            if target:
                call = {**call, "args": [f"dc:SIDE/{target}.lvl{sep}{suffix}", *args[1:]]}
            new_calls.append(call)
            continue
        is_dc = norm[:3].lower() == "dc:"
        rel = norm[3:] if is_dc else norm
        parts = [p for p in rel.split("/") if p]
        if len(parts) == 2 and parts[0].lower() == "side" and parts[1].lower().endswith(".lvl"):
            side = parts[1][:-4].lower()
            tail = (sep + suffix) if sep else ""
            if side in scoped_sides and (is_dc or not child(active_lvl_pc, "side", f"{side}.lvl")):
                target_side = scoped_sides[side]
                new_calls.append({**call, "args": [f"dc:SIDE/{target_side}.lvl{tail}", *args[1:]]})
                continue
            if is_dc or not child(active_lvl_pc, "side", f"{side}.lvl"):
                if child(add_on.root, "side", f"{side}.lvl"):
                    new_calls.append({**call, "args": [f"dc:SIDE/{side}.lvl{tail}", *args[1:]]})
                elif child(active_lvl_pc, "side", f"{side}.lvl"):
                    problems.append(f"{manifest['script']}: using the game's SIDE/{side}.lvl instead of missing {raw_path}.")
                    new_calls.append({**call, "args": [f"SIDE/{side}.lvl{tail}", *args[1:]]})
                else:
                    note = f"{add_on.name}: skipped missing optional archive {raw_path}"
                    if note not in problems:
                        problems.append(note)
                continue
            if side in (game_scopes or {}):
                new_calls.append({**call, "args": [f"dc:SIDE/{game_scopes[side]}.lvl{tail}", *args[1:]]})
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
    """Join ucfb chunks in archive order for the 2004 importer (zero_mod1)."""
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


def _check_rosters(base, rosters, problems):
    """Report only definite losses. An explicit spawn can select a soldier
    outside a package, and a different roll can load another recorded army."""
    infantry, unavailable = {}, set()
    for (map_id, script), (manifest, sides) in rosters.items():
        teams = {}
        for call in manifest["calls"]:
            args = call["args"]
            if call["name"] != "AddUnitClass" or len(args) < 2 or args[0] not in range(1, 8):
                continue
            if name := clean_unit_name(args[1]):
                teams.setdefault(int(args[0]), set()).add(name)
        if not teams:
            continue
        available, files = set(), []
        for side in sides:
            path = f"sides/{side}/units.json"
            files.append(path)
            if side not in infantry:
                root = PUBLIC if (PUBLIC / path).is_file() else base
                infantry[side] = {name.lower() for name, unit in _prepared_units(root, side).items()
                                  if isinstance(unit, dict) and unit.get("actor")
                                  and unit.get("base") in ("soldier", "walkerdroid")}
            available.update(infantry[side])
        for team, names in teams.items():
            if names.isdisjoint(available):
                problems.append(f"{script}: team {team} has no usable soldiers ({', '.join(sorted(names))}). "
                                f"Checked {', '.join(files) or 'no prepared armies'}.")
                if team in (1, 2):
                    unavailable.add((map_id, script))
    return unavailable


def check_recorder_failure(error):
    """A missing or terminated recorder cannot tell us a map is bad."""
    if isinstance(error, OSError) and (not error.filename or Path(error.filename).suffix.lower() not in (".lvl", ".script")):
        raise error
    if isinstance(error, RuntimeError) and (
            re.search(r"\(rc=(?:-\d+|\d{3,})\)", str(error)) or "timed out after" in str(error)):
        raise error


def setup_problem(script, error):
    """Why a mission's setup could not be recorded, naming the extension it cannot start without."""
    if "`GameExt'" in str(error):
        return f"{script}: cannot start without BF2 Game Extension, which Battlefront Eternal does not run."
    return f"{script}: its setup could not be recorded ({error})"


def take_extension_features(row, manifest):
    """Move what the mission uses of BF2 Game Extension from its recording to its menu row: the
    prepared files stay as they are, and the player is told before the battle."""
    if features := manifest.pop("extension_features", None):
        row["missing"] = features


def extension_notes(rows):
    """One note for the missions that use the same features of BF2 Game Extension."""
    missions = {}
    for row in rows:
        if row.get("missing"):
            missions.setdefault(tuple(row["missing"]), []).append(row["script"])
    return [f"Not supported yet from BF2 Game Extension: {', '.join(features)}. "
            f"May not play correctly: {', '.join(scripts)}." for features, scripts in missions.items()]


def report_missing_maps(expected, missions, problems):
    """Keep the reason beside each lost map, before cosmetic notes. A map
    with even one playable mode stays on the menu."""
    playable = {row["map"] for row in missions if row["plays"]}
    lost = []
    for name in sorted(set(expected) - playable):
        scripts = {row["script"] for row in missions if row["map"] == name}
        reason = next((p for p in problems if p.startswith(f"{name}: skipped map ")), None)
        if not reason:
            reason = next((p for p in problems if "team " in p and any(
                p.startswith(f"{script}:") or f"({script}):" in p for script in scripts)), None)
        if not reason:
            reason = next((p for p in problems if p.startswith(f"{name}: ")), None)
        if reason:
            problems.remove(reason)
            detail = reason.removeprefix(f"{name}: ")
        else:
            detail = "No playable mission was found."
        lost.append(f"Map left out: {name}. {detail}")
    problems[:0] = lost
    return bool(lost)


def sound_problems(public, finished):
    """Diagnostics for unreadable banks from completed map steps."""
    for key in sorted(finished):
        if key.startswith("map:"):
            path = public / "maps" / key[4:] / "sound-problems.json"
            if path.is_file():
                yield from json.loads(path.read_bytes())


def menu_missions(rows, finished, locl, unavailable=()):
    """Prepare one receipt entry per mission whose setup was recorded, preferring the add-on's own entry."""
    missions = {}
    for row in rows:
        mission_id = f"swbf2/{row['map']}:{row['era']}:{row['mode']}"
        if mission_id in missions:
            continue
        ready = (f"map:{row['map']}" in finished and f"effects:{row['map']}" in finished
                 and (row["map"], row["script"]) not in unavailable)
        # A v1.3 change.name can be either a localization key or a literal name.
        missions[mission_id] = {
            "id": mission_id,
            **{k: row[k] for k in ("map", "era", "mode", "script", "online", "singleplayer", "addOn",
                                   "mapColor", "modeDescription", "missing") if k in row},
            "mapNameKey": f"mapname.name.{row.get('nameOf', row['map'])}",
            "mapName": map_name(locl, row.get("nameOf", row["map"])),
            "modeName": text(locl, row.get("modeName"), row.get("modeLabel") or row["mode"]),
            "eraName": text(locl, row.get("eraName"), row.get("eraLabel") or row["era"]),
            "prepared": ready, "plays": ready,
        }
    return list(missions.values())


def install(work, root, key="", written=()):
    """Move what one step wrote into the mod's folder, its sound index merged with the others'. Maps
    prepared side by side can write one stream: `written` has the files of the steps before it."""
    from zero_outputs2 import SOUND_INDEX, merge_sound_index
    zero_mod_sound.keep_streams(work, root, key, written)
    installed = []
    for path in sorted(p for p in work.rglob("*") if p.is_file()):
        rel = path.relative_to(work).as_posix()
        if rel == SOUND_INDEX or rel.startswith(".locks/") or rel in (".prepare.lock", ".bfe-family.json", "missions.json"):
            continue
        target = root / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        replace(path, target)
        installed.append(target)
    if (work / SOUND_INDEX).is_file():
        merge_sound_index(root, work)
        installed.append(root / SOUND_INDEX)
    return zero_mod_resume.products(root, installed)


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
    zero_mod_sound.keep_audio_pairs(root, base, same)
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
    from prepare import STEP, Ran, addon_content_error, emit, needs, run_steps, run_tool, say, step, why
    from zero_hud2 import has_hud_files, write_hud_files
    from zero_load2 import write_loading_screen
    from zero_mission2 import data_files

    base = base_library()
    check_base_version(base)
    own, library = (Path(plain(folder.resolve())) for folder in (PUBLIC, base))
    if own == library or own in library.parents:
        raise ValueError("A mod needs its own output folder outside the game library.")
    PUBLIC.mkdir(parents=True, exist_ok=True)
    receipt_path = PUBLIC / RECEIPT
    try:
        receipt = json.loads(receipt_path.read_bytes())
        if not isinstance(receipt, dict):
            receipt = {}
    except (OSError, ValueError):
        receipt = {}
    zero_mod_resume.check_destination(PUBLIC, receipt)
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
    bad = bad_archives(replaces, GAME, SWBF2)
    problems = [*bad.values()]
    if replaces:
        problems.extend(no_effect_notes(
            replaces,
            SWBF2,
            contributed_strings=contributed_strings,
            handled_targets=option_owned_targets(options_spec).union(plan["interface_files"]),
        ))

    (PUBLIC / ".locks").mkdir(parents=True, exist_ok=True)
    scratch = Path(tempfile.mkdtemp(prefix="manifests-", dir=PUBLIC / ".locks"))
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
        active_shell = resolve(GAME, shell_archive)
        added_stock_rows = []
        if plan and (plan["shell_lvl"] or plan["mission_lvl"]):
            try:
                active_tables = read_mission_list_tables(resolve(active_lvl_pc, shell_archive))
                active_listed = listed_missions(active_lvl_pc, tables=active_tables)
                added_stock_rows = [row for row in active_listed if row["script"] not in stock_scripts]
                active_shell = resolve(active_lvl_pc, shell_archive)
            except (OSError, ValueError, RuntimeError) as error:
                problems.append(f"shell.lvl: could not read extended mission list ({error})")

        active_by_map = {}
        for row in active_listed:
            active_by_map.setdefault(row["map"], []).append(row)

        visible_files = zero_mod_skins.physical_files(active_lvl_pc, zero_mod_skins.flag_groups(options_spec or {}))
        addon_tables = with_extended_tables(active_tables)
        game_scripts = stock_scripts | {row["script"] for row in active_listed}
        rows = []
        for add_on in add_ons:
            try:
                found, left_out = addon_missions(add_on, addon_tables, game_scripts,
                                                 shell=active_shell, add_ons=add_ons,
                                                 game_files=visible_files)
            except (OSError, ValueError, RuntimeError) as error:
                check_recorder_failure(error)
                problems.append(f"{add_on.name}: its addme script could not be read ({error})")
                continue
            rows.extend(row for row in found if row["script"] not in {r["script"] for r in rows})
            problems.extend(left_out)

        if add_ons and not rows and not replaces:
            if not problems:
                single, multi = ADDON_LISTS
                for add_on in add_ons:
                    try:
                        listing = read_addon_listing(add_on.script)
                        lists = listing["lists"]
                        listed = list_missions({**addon_tables, single: lists.get(single) or [],
                                                multi: lists.get(multi) or []})
                    except (OSError, ValueError, RuntimeError):
                        listed = []
                    if listed:
                        problems.append(f"{add_on.name}: its setup script lists {len(listed)} "
                                        f"battle{'s' if len(listed) != 1 else ''}, but none could be used here.")
                    else:
                        problems.append(f"{add_on.name}: its setup script adds no battles this version can find.")
            emit("error", message="No battle in this mod could be made ready to play.", problems=problems,
                 nothingToPrepare=True)
            save(receipt_path, {"version": RECEIPT_VERSION, "swbf2Version": PREPARED_VERSION, "complete": False,
                                "missions": [], "problems": problems, "family": SWBF2, "nothingToPrepare": True})
            return 1

        # Each mission's setup, read from its own add-on's mission.lvl, then the worlds the missions of each
        # map are fought in (world_plans): a mission may be moved to a map of its own. On the way, the armies
        # each add-on's missions read from its own folder.
        add_on_by_name = {add_on.name: add_on for add_on in add_ons}
        addon_files = set(_addon_files(add_ons))
        file_indices, script_choices, side_classes = {}, {}, {}

        def setup(archive, script, add_on=None):
            # A mission can choose its army with ScriptCB_IsFileExist before
            # ReadDataFile. Only dc: is local to the active add-on.
            owner = add_on.name if add_on else None
            if owner not in file_indices:
                present = visible_files
                if add_on:
                    prefix = f"../../addon/{owner}/{add_on.root.relative_to(add_on.folder).as_posix()}/".lower()
                    local = {"dc:" + path[len(prefix):] for path in addon_files if path.startswith(prefix)}
                    present = visible_files | addon_files | local
                index = scratch / f"present-files-{len(file_indices)}.json"
                index.write_text(json.dumps(sorted(present)), encoding="utf-8")
                file_indices[owner] = index, present
            file_index, present = file_indices[owner]
            manifest = read_mission_manifest(archive, script, present_files=file_index)
            # Keep only successful probes. An unrelated new file must not change online agreement.
            queried = {args[0].strip().replace("\\", "/").lstrip("/").lower()
                       for call in manifest["calls"] if call["name"] == "ScriptCB_IsFileExist"
                       and (args := call["args"]) and isinstance(args[0], str)}
            if add_on and manifest.get("loaded_scripts"):
                if archive not in script_choices:
                    script_choices[archive] = _random_script_names(archive)
                manifest = _include_random_files(manifest, script_choices[archive], add_on, add_on_by_name,
                                                 side_classes, queried, active_lvl_pc=active_lvl_pc)
            if queried & present:
                manifest["presentFiles"] = sorted(queried & present)
            return manifest

        by_map = {}
        for row in rows:
            by_map.setdefault(row["map"], []).append(row)
        read = []
        addon_present_sides = {}
        for map_id, map_rows in by_map.items():
            for row in map_rows:
                add_on = add_on_by_name.get(row.get("addOn"))
                archive = child(add_on.root, "mission.lvl") if add_on else None
                archive = archive or mission_archive(map_id)
                try:
                    manifest = setup(archive, row["script"], add_on)
                except (OSError, ValueError, RuntimeError) as error:
                    check_recorder_failure(error)
                    problems.append(setup_problem(row["script"], error))
                    continue
                take_extension_features(row, manifest)
                if add_on:
                    manifest = _readable_addon_sides(manifest, add_on, add_on_by_name, active_lvl_pc, problems)
                read.append((row, manifest, add_on.root if add_on else None, archive))
                if add_on is None:
                    continue
                for explicit, side in _addon_side_reads(manifest):
                    owner = add_on_by_name.get(explicit) if explicit else add_on
                    if owner and child(owner.root, prof.side_dir, f"{side}.lvl"):
                        addon_present_sides.setdefault(owner.name, set()).add(side)

        # Replacement worlds, stock maps whose scripts in mission.lvl changed, and maps with
        # missions added by a replacement shell.lvl (such as v1.3 Campaign missions + spa2/spa4).
        replace_worlds = set(plan["worlds"]) if plan else set()
        sky_maps = sky_replaced_maps(replaces, stock_by_map)
        if sky_maps:
            replace_worlds.discard(SKY_ARCHIVE[:-4])
            replace_worlds.update(sky_maps)
        # A listing or script change can require re-extraction even when the
        # world's archive and sky are still the ones in the game library.
        replaced_archives = replace_worlds.copy()
        if plan and plan["mission_lvl"]:
            replace_worlds.update(changed_stock_maps(GAME, active_lvl_pc, active_listed))
        for row in added_stock_rows:
            replace_worlds.add(row["map"])
        active_mission_lvl = resolve(active_lvl_pc, "mission.lvl")
        replacements = []
        for map_id in sorted(replace_worlds):
            map_rows = active_by_map.get(map_id) or []
            if not map_rows and map_id not in by_map:
                problems.append(f"{map_id}: no mission uses this world archive.")
            addon_scripts = {r["script"] for r in by_map.get(map_id, ())}
            for row in map_rows:
                if row["script"] in addon_scripts:
                    continue
                try:
                    manifest = setup(active_mission_lvl, row["script"])
                except (OSError, ValueError, RuntimeError) as error:
                    check_recorder_failure(error)
                    problems.append(setup_problem(row["script"], error))
                    continue
                take_extension_features(row, manifest)
                replacements.append((row, manifest, None, active_mission_lvl))

        problems.extend(extension_notes(row for row, *_ in replacements + read))

        # Every selection must have its world and script source before any map is built.
        # Reserve unchanged library maps too, so a split cannot shadow one of them.
        shared_worlds = ((by_map.keys() | replace_worlds) & stock_maps) - replaced_archives
        entries = library_world_entries(base, shared_worlds)
        plans, moved, plan_problems = world_plans(replacements + read, active_lvl_pc, stock_maps.union(active_by_map),
                                                library_entries=entries)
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
        # Battles on a map of the library are played beside the game's and other mods', so the armies they
        # bring, and the game's they ask more of, are the add-on's by name.
        extending = {row["addOn"] for row, *_ in read if row.get("extends")}
        game_scopes = {}
        for aname in sorted(extending):
            asked = extended_game_sides(base, [m for row, m, *_ in read if row.get("addOn") == aname])
            game_scopes[aname] = {side: f"{aname}__game_{side}" for side in sorted(asked)
                                  if child(active_lvl_pc, prof.side_dir, f"{side}.lvl")}
            for side, target_side in game_scopes[aname].items():
                own.add(target_side)
                _link_or_copy(child(active_lvl_pc, prof.side_dir, f"{side}.lvl"), joined / f"{target_side}.lvl")
        for aname, present in sorted(addon_present_sides.items()):
            add_on = add_on_by_name[aname]
            scoped_by_addon[aname] = {}
            for side in sorted(present):
                game_archive = child(active_lvl_pc, prof.side_dir, f"{side}.lvl")
                mine = child(add_on.root, prof.side_dir, f"{side}.lvl")
                collides = bool(game_archive and game_archive.is_file()) or len(side_owners.get(side, ())) > 1
                target_side = f"{aname}__{side}" if collides or aname in extending else side
                scoped_by_addon[aname][side] = target_side
                own.add(target_side)
                # Keep the explicitly addressed archive intact. The class and model
                # readers take the first match, even across same-named packages.
                # Game reads keep their own side id, with parents shared below.
                if mine and mine.is_file():
                    _link_or_copy(mine, joined / f"{target_side}.lvl")

        # Second pass: each add-on mission's manifest reads its scoped sides and drops missing optional
        # archives; a mission world_plans moved is prepared on its own map, keeping the name it was written for.
        manifests, stock, sides, recorded = {}, set(), {}, []
        whole_sides = set()
        rosters = {}
        layer_cache = {}
        replace_map_manifests, recorded_replacements, extra_needed_sides = {}, {}, {}
        for row, manifest, _, archive in replacements + read:
            add_on = add_on_by_name.get(row.get("addOn"))
            if add_on is not None:
                try:
                    manifest = _sanitize_addon_manifest(manifest, add_on, active_lvl_pc,
                                                        scoped_by_addon.get(add_on.name, {}), problems, scoped_by_addon,
                                                        game_scopes.get(add_on.name))
                    manifest = _entity_sides(manifest, add_on, add_on_by_name, joined)
                    if dc_sides(manifest):
                        manifest = _include_random_units(manifest, script_choices.get(archive, {}), joined, side_classes)
                        manifest = _include_declared_units(manifest, joined)
                except (OSError, ValueError, RuntimeError) as error:
                    problems.append(f"{row['script']}: skipped mission with an unusable army ({error})")
                    continue
            if row["script"] in moved:
                row = {**row, "map": moved[row["script"]], "nameOf": row["map"]}
            map_id = row["map"]
            if (plans.get(map_id) or {}).get("missingWorld"):
                continue
            # One advertised mode can request a package that the add-on never shipped.
            # Keep the other modes on the map and report the exact missing layers.
            assets = mission_assets(manifest, map_id)
            missing = _missing_world_layers(plans.get(map_id), assets["layers"], layer_cache)
            if missing:
                problems.append(f"{row['script']}: skipped mission with missing world layers {', '.join(missing)}")
                continue
            rosters[map_id, row["script"]] = (manifest, assets["sides"])
            # The mission selector is empty for a whole read. Preparation
            # still needs each named package, including those absent from
            # the game's library or supplied by a replacement archive.
            requests = extra_needed_sides if add_on is None else sides
            for path, names in data_files(manifest):
                archive_path = PurePosixPath(path)
                if archive_path.parent.name == "side":
                    units = requests.setdefault(archive_path.stem, [])
                    units.extend(name for name in names if name not in units)
            if add_on is None:
                replace_map_manifests.setdefault(map_id, []).append(manifest)
                recorded_replacements[row["script"]] = row
                continue
            manifests.setdefault(map_id, []).append(manifest)
            recorded.append(row)
            own |= dc_sides(manifest)
            stock |= game_sides(manifest)
            whole_sides.update(side for side, names in assets["sides"].items() if not names and side in own)

        effect_only = changed_effect_missions(
            base, active_by_map, plan, {row["script"] for row, *_ in replacements + read},
            setup, active_mission_lvl, problems)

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
                    recorded_for_map.append(setup(active_mission_lvl, row["script"]))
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
        prepare_sides, unread = sides_to_prepare(base, sides, extra_needed_sides, own, replaced_sides)
        for side in unread:
            problems.append(f"side/{side}.lvl: no battle reads this army.")

        addon_core_archives = []
        for add_on in add_ons:
            core = child(add_on.root, "core.lvl")
            if core and zero_addon.readable_archive(core, active_lvl_pc):
                addon_core_archives.append((f"addon/{add_on.name}/core.lvl", core))
            elif core:
                problems.append(f"{add_on.name}: skipped unreadable text file core.lvl")
        # One precedence decision for the loading catalog, HUD and mission receipt.
        resolved_strings = extra_languages(replaces, interface_addon, addon_core_archives)

        input_rows = [
            RECEIPT_VERSION,
            PREPARED_VERSION,
            sorted(os.environ.get(zero_addon.MOD_ADDONS, "").split(os.pathsep)),
            zero_mod_resume.input_files(base, add_ons, replaces),
            options_stamp(options_spec),
            sorted(visible_files),
            interface_addon.as_posix() if interface_addon else "",
            [(rel, zero_mod_resume.digest(path))
             for rel in ("localize_main.lvl", "fonts/arialblack_default.lvl", "fonts/arialblack_2k.lvl",
                         "fonts/arialblack_4k.lvl")
             if interface_addon and (path := child(interface_addon, *rel.split("/"))) and path.is_file()],
            [m for ms in manifests.values() for m in ms],
            [m for ms in replace_map_manifests.values() for m in ms],
            effect_only, audio_only_maps,
            prepare_sides,
            sorted((key, [w["read"] for w in plan_["worlds"]], (plan_.get("sky") or {}).get("read"))
                   for key, plan_ in plans.items()),
        ]
        if entries:
            input_rows.append(entries)

        steps = []

        skipped = set()
        # The step whose files are being moved into the mod's folder. It stays here when that fails
        # part way: what is there is then no step's, and nothing may be added to it or kept.
        torn = []

        class Skipped(Ran):
            """Unblock dependent steps without caching a failed add-on product."""

        def in_work(action, *, optional=False):
            def run():
                kind, _, name = STEP.item[0].partition(":")
                if kind == "effects" and f"map:{name}" in skipped:
                    return Skipped(True)
                with install_lock:  # held while files are moved: a name seen here is a failure's
                    if torn:
                        return Ran(False, [f"Stopped after the files of {torn[0]} could not be put in place."])
                work = Path(tempfile.mkdtemp(prefix="products-", dir=PUBLIC / ".locks"))
                try:
                    result = action(work)
                    if result:
                        with install_lock:
                            if torn:
                                raise ValueError(f"Stopped after the files of {torn[0]} could not be put in place.")
                            torn.append(STEP.item[0])
                            products.append([STEP.item[0], install(work, PUBLIC, STEP.item[0], products)])
                            torn.clear()
                    elif optional and addon_content_error(result):
                        return Skipped(True, [why(result)])
                    return result
                except Exception as error:  # noqa: BLE001 - the step fails, the others go on
                    return Ran(False, [str(error)])
                finally:
                    rmtree(work, ignore_errors=True)
            return run

        def tool(work, name, *arguments, env_extra=None):
            env = (
                dict(os.environ, BFE_CONTENT_DIR=str(work), BFE_GAME_DIR=str(virt_root))
                if virt_root is not None
                else dict(os.environ, BFE_CONTENT_DIR=str(work))
            )
            if env_extra:
                env.update(env_extra)
            return run_tool(name, *arguments, env=env)

        # The plan gives each map step a single mission archive.
        conflicts = manifests.keys() & replace_map_manifests.keys()
        if conflicts:
            raise ValueError(f"Several mission archives planned for the same map: {sorted(conflicts)}")
        all_map_manifests = {**replace_map_manifests, **manifests}
        for map_id, map_manifests in sorted(all_map_manifests.items()):
            paths = []
            for manifest in map_manifests:
                path = scratch / f"{map_id}-{manifest['script'].lower()}.json"
                path.write_text(json.dumps(manifest, sort_keys=True), encoding="utf-8")
                paths.append(path)
            flags = [v for p in paths for v in ("--manifest", p)]
            # Publish the map and its drawing packs in the same receipt step.
            # Even an empty pack overrides a stock world that did have one.
            def extract_map(work, m=map_id, f=tuple(flags), setups=tuple(map_manifests)):
                from zero_scripts2 import validate_map_scripts
                result = tool(work, "extract.py", m, "--only", "map", "--with-scenery", *f)
                if result:
                    validate_map_scripts(work, m, setups, Path(plans[m]["mission"]), plans[m].get("nameOf"))
                return result
            steps.append(step(f"map:{map_id}", "core", map_id, 8, True, in_work(extract_map, optional=map_id in manifests)))

        for map_id in sorted(all_map_manifests.keys() | effect_only.keys()):
            paths = [scratch / f"{map_id}-{m['script'].lower()}.json" for m in all_map_manifests.get(map_id, ())]
            for manifest in effect_only.get(map_id, ()):
                path = scratch / f"{map_id}-{manifest['script'].lower()}.json"
                path.write_text(json.dumps(manifest, sort_keys=True), encoding="utf-8")
                paths.append(path)
            steps.append(step(f"effects:{map_id}", "core", f"{map_id} effects", 2, True,
                              in_work(lambda work, m=map_id, ps=tuple(paths): tool(work, "zero_fx2.py", m, *ps),
                                      optional=map_id in manifests),
                              after=(f"map:{map_id}",) if map_id in all_map_manifests else ()))

        # A side can be scoped even when its archive lives under the game folder.
        # Keep the add-on's vehicle names local to the sides it owns.
        side_sources = {target: owner for scopes in (scoped_by_addon, game_scopes)
                       for owner, mapping in scopes.items() for target in mapping.values()}
        for side, names in sorted(prepare_sides.items()):
            flags = [v for raw_name in names if (name := clean_unit_name(raw_name)) for v in ("--unit", name)]
            if names and side in whole_sides:
                flags.append("--whole-side")
            def extract_side(work, s=side, f=tuple(flags)):
                result = tool(work, "extract.py", "--only", "side", "--side", s, *f,
                              env_extra={"BFE_MOD_SIDE_OWNER": side_sources.get(s, "")})
                if result:
                    index = json.loads((work / "sides" / s / "units.json").read_bytes())
                    if not isinstance(index.get("units"), dict):
                        raise ValueError(f"{s}: invalid prepared unit index")
                return result
            steps.append(step(f"side:{side}", "core", side, 3, True,
                              in_work(extract_side, optional=side in own and side not in replaced_sides)))

        # The mod's user scripts read as class rules, with the bodies and pictures they name
        # (tools/zero_mod_skins.py), once its armies are written.
        skins_mod = zero_mod_skins.mod_id_of(options_spec)
        if skins_mod and zero_mod_skins.wanted(options_spec, replaces):
            # Every mission the mod's list offers (a replaced shell.lvl's added ones too), each
            # with whether it is a campaign mission (the scripts may ask IsCampaign()).
            skin_missions = scratch / "skins-missions.json"
            # The recorder opens the archives: their own spelling, which a long Windows path must keep.
            skin_missions.write_text(json.dumps(
                [{"key": row["script"].lower(), "archive": str(active_mission_lvl), "script": row["script"],
                  "campaign": row.get("mode") == "c"} for row in active_listed]
                + [{"key": row["script"].lower(), "archive": str(mission_archive(row["map"])),
                    "script": row["script"], "campaign": row.get("mode") == "c", "addOn": row.get("addOn"),
                    "scopedSides": scoped_by_addon.get(row.get("addOn"), {}),
                    "localOnlySides": [side for side in scoped_by_addon.get(row.get("addOn"), {})
                                       if not child(active_lvl_pc, prof.side_dir, f"{side}.lvl")]}
                   for row in recorded]), encoding="utf-8")
            # The class scripts run for every mission and every choice the player can make,
            # in recorder batches side by side: the step keeps the cores they take.
            skin_choices = 1 + sum(max(0, len(g.get("choices") or []) - 1)
                                   for g in zero_mod_skins.flag_groups(options_spec or {}))
            skin_replays = (len(active_listed) + len(recorded)) * skin_choices
            skin_workers = zero_mod_skins.replay_workers(args.jobs)
            steps.append(step("skins", "core", "Class looks", max(3, skin_replays // 128), True, in_work(
                lambda work: tool(work, "zero_mod_skins.py", "--prepared", PUBLIC, "--base", base,
                                  "--missions", skin_missions, "--mod-id", skins_mod,
                                  "--jobs", skin_workers)),
                after=("side:",), cores=skin_workers))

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
                        wanted = sorted(units) if side in whole_sides else names
                        kept = [n for n in dict.fromkeys(n.lower() for n in wanted) if n in units]
                        if kept:
                            flags += ["--side", side, *[x for n in kept for x in ("--unit", n)]]
                else:
                    for side in fp_target_sides:
                        units = library_units(PUBLIC, side) or library_units(base, side)
                        wanted = sorted(units) if side in whole_sides else prepare_sides.get(side) or sides.get(side) or sorted(units)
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
        loading_missions = [(row, add_on_by_name[row["addOn"]].root) for row in recorded
                            if row.get("addOn") in add_on_by_name]
        local_loads = any(child(root, "load") for _, root in loading_missions)
        if (plan and plan["loading"]) or (local_loads and child(active_lvl_pc, "load", "load.lvl")):
            def run_loading(work):
                write_loading_screen(active_lvl_pc, work, extra=resolved_strings[0], missions=loading_missions)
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
            # Include the preset and reader in the plan identity.
            def run_post_effects(work, settings=effects_settings):
                from zero_post_effects import write_post_effects
                if write_post_effects(settings, work, os.environ.get(MOD_NAME, "")) is None:
                    with install_lock:
                        (PUBLIC / POST_EFFECTS).unlink(missing_ok=True)
                return Ran(True, [])
            steps.append(step(f"post-effects:{post_effects_stamp(effects_settings)}", "core", "Post effects", 1, True,
                              in_work(run_post_effects)))
        # The Enhanced sound of the mod's own banks and streams (tools/zero_mod_sound.py), once they are
        # all written; none when the library has none (the player's choice) or the run leaves it out.
        enhance = enhanced_sound_wanted(args, base)
        if enhance:
            def run_enhanced_sound(work):
                result = zero_mod_sound.make(PUBLIC, base, work, args.jobs, run_tool, os.environ)
                return Ran(True, []) if result is None else result
            steps.append(step("sound:enhanced", "extra", "Enhancing the mod's sound", 6, True, in_work(run_enhanced_sound),
                              after=("map:", "audio:", "sound-streams", "common")))
        if interface_addon is not None:
            def run_interface_config(work):
                write_interface_scripts_config(interface_addon, work, options_spec)
                write_hud_fonts(interface_addon, work)
                return Ran(True, [])
            steps.append(step("interface-scripts", "core", "Interface battle settings", 1, True,
                              in_work(run_interface_config)))
        if plan and plan["user_scripts"]:
            def run_user_scripts(work):
                write_user_scripts(replaces, work)
                return Ran(True, [])
            steps.append(step("user-scripts", "core", "User scripts", 1, True,
                              in_work(run_user_scripts)))
        title_aliases = {row["map"]: row["nameOf"] for row in recorded if row.get("nameOf")}
        if contributed_strings or addon_core_archives or title_aliases:
            after_keys = tuple(k for k in ("common", "hud") if any(s[0] == k for s in steps))

            def run_strings():
                try:
                    with install_lock:
                        merge_extra_strings(
                            replaces, PUBLIC, base, SWBF2,
                            interface_addon=interface_addon, extra_archives=addon_core_archives,
                            title_aliases=title_aliases, resolved=resolved_strings,
                            full_merge=bool(add_ons),
                        )
                        products.append(["strings", zero_mod_resume.products(PUBLIC, (PUBLIC / "common").rglob("*.json"))])
                    return Ran(True, [])
                except Exception as error:  # noqa: BLE001 - report step failure cleanly
                    return Ran(False, [str(error)])
            steps.append(step("strings", "core", "Extra text tables", 1, True, run_strings, after=after_keys))

        if not steps:
            if not problems:
                problems.append("Nothing in its files could be prepared by this version.")
            emit("error", message="Nothing in this mod could be made ready to play.", problems=problems,
                 nothingToPrepare=True)
            save(receipt_path, {"version": RECEIPT_VERSION, "swbf2Version": PREPARED_VERSION, "complete": False,
                                "missions": [], "problems": problems, "family": SWBF2, "nothingToPrepare": True})
            return 1

        emit("plan", total=sum(s[3] for s in steps), steps=[
            dict(key=k, phase=p, label=label, weight=w, available=a) for k, p, label, w, a, *_ in steps])
        failures = []
        input_rows.append([(s[0], needs(s)["after"]) for s in steps])
        inputs = hashlib.sha256(json.dumps(input_rows, sort_keys=True).encode()).hexdigest()
        products = zero_mod_resume.resume(PUBLIC, receipt, inputs, steps)
        done = {key for key, _ in products}
        state = {"version": RECEIPT_VERSION, "swbf2Version": PREPARED_VERSION, "inputs": inputs,
                 "done": sorted(done), "products": list(products), "complete": False}

        def finish(item, result, started):
            key, phase, label, weight = item[:4]
            kind, _, name = key.partition(":")
            # Add-on steps publish only complete products. A broken world
            # costs its missions, a broken effects pack only its visuals.
            if isinstance(result, Skipped):
                skipped.add(key)
                if kind == "side":
                    problems.append(f"SIDE/{name}.lvl: skipped unreadable army. {why(result)}")
                elif kind == "map" or f"map:{name}" not in skipped:
                    problems.append(f"{name}: skipped {kind} during preparation. {why(result)}")
                emit("step", key=key, status="done", phase=phase, label=label, weight=weight,
                     seconds=round(time.time() - started, 1))
                return
            if key == "sound:enhanced" and not result and not failures:
                rmtree(PUBLIC / "audio/enhanced", ignore_errors=True)
                torn.clear()  # its files were all in that folder
                problems.append(f"Could not enhance the mod's audio. Using original sound. {why(result)}")
                say(problems[-1])
                result = Ran(True, [])
            error = "" if result else step_error(key, bad, why(result))
            if result:
                done.add(key)
                state["done"] = sorted(done)
                with install_lock:
                    state["products"] = None if torn else [row for row in products if row[0] in done]
                save(receipt_path, {**state, "missions": [], "problems": problems, "family": SWBF2})
            else:
                failures.append({"id": key, "label": label, "error": error})
                if torn:
                    # Without a list of its files the next run starts the folder again.
                    state["products"] = None
                    save(receipt_path, {**state, "missions": [], "problems": problems, "family": SWBF2})
                problems[:] = [note for note in problems if not error.startswith(note)]  # said once
            emit("step", key=key, status="done" if result else "failed", phase=phase, label=label, weight=weight,
                 seconds=round(time.time() - started, 1), error=error)

        pending = []
        for item in steps:
            if item[0] in done:
                emit("step", key=item[0], status="done", cached=True, phase=item[1], label=item[2], weight=item[3])
            else:
                pending.append(item)
        save(receipt_path, {**state, "missions": [], "problems": problems, "family": SWBF2})
        run_steps(pending, args.jobs, finish, require_success=True)
        from zero_language import text as text_language
        from zero_locl import localization
        core_path = resolve(active_lvl_pc, "core.lvl")
        core = core_path.read_bytes() if core_path.is_file() else b""
        language = text_language(core, active_lvl_pc, family=SWBF2)
        locl = localized_table(localization(core, language, first=True), resolved_strings[0].get(language))
    finally:
        rmtree(scratch, ignore_errors=True)
        rmtree(PUBLIC / ".locks", ignore_errors=True)

    finished = set(state["done"])
    # A patch can expose missions already in the game's mission.lvl without
    # bringing a single add-on map. Keep them in both the menu's receipt and
    # the replacement overlay. A failed recording must not inherit another
    # mission's successful map and effects steps, even on a resumed run.
    added = [recorded_replacements[row["script"]] for row in added_stock_rows if row["script"] in recorded_replacements]
    unavailable = _check_rosters(base, rosters, problems) if not failures else set()
    problems.extend(sound_problems(PUBLIC, finished))
    missing_effects = {key for key in skipped if key.startswith("effects:")}
    missions = menu_missions(recorded + added, finished | missing_effects, locl, unavailable)
    if not failures:
        report_missing_maps((moved.get(row["script"], row["map"]) for row in rows), missions, problems)
    shell_missions = [{k: row[k] for k in ("id", "map", "era", "mode", "script", "online", "singleplayer", "prepared", "plays") if k in row}
                      for row in missions if "addOn" not in row]
    if shell_missions:
        save(PUBLIC / "missions.json", {"version": 2, "missions": shell_missions})
    else:
        (PUBLIC / "missions.json").unlink(missing_ok=True)
    complete = not failures and all(s[0] in finished or s[0] in skipped for s in steps)
    if complete and add_ons and not replaces and not effects_settings and not any(row["plays"] for row in missions):
        emit("error", message="No battle in this mod could be made ready to play.", problems=problems,
             nothingToPrepare=True)
        save(receipt_path, {**state, "family": SWBF2, "missions": missions, "problems": problems, "nothingToPrepare": True})
        return 1
    # What the class looks step met (tools/zero_mod_skins.py), and the user scripts it does not read.
    for problem in zero_mod_skins.unread_scripts(options_spec, replaces) + (
            zero_mod_skins.problems_of(PUBLIC, skins_mod) if skins_mod else []):
        if problem not in problems:
            problems.append(problem)
    overlay_files, replaced_banks = [], []
    if complete:
        if wrong := zero_mod_resume.mismatch(PUBLIC, state.pop("products")):
            raise ValueError(f"Prepared files changed or went missing during mod preparation ({wrong}). Try preparing again.")
        # Pruning and option deltas change the meaning of the inventory. Never
        # resume from partially pruned files or a subsequently linked library.
        save(receipt_path, {**state, "family": SWBF2})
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
                        "overlayFiles": overlay_files, "replacedBanks": replaced_banks,
                        # The desktop fills these two indexes with the add-on's missions after linking.
                        "overlaySizes": [None if add_ons and rel in ("missions.json", "common/shell/load2.json")
                                         else (PUBLIC / rel).stat().st_size for rel in overlay_files],
                        "optionFiles": sorted(p.relative_to(PUBLIC).as_posix()
                                              for p in (PUBLIC / OPTIONS_DIR).rglob("*") if p.is_file())})
    for problem in problems:
        say(f"mod: {problem}")
    emit("finished", failed=[f["id"] for f in failures], failures=failures, addOnFailures=[],
         missions=sum(m["plays"] for m in missions))
    return 0 if complete else 1
