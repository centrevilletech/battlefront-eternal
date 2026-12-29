"""A mod's add-on maps and replacements for the 2004 game, prepared beside the library (docs/mods-internals.md).

Run as `prepare.py --mod` with the 2004 game's profile, BFE_MOD_ADDONS naming
the mod's add-on folders and/or BFE_MOD_REPLACES naming a JSON map of normalized
replacement targets to source files, BFE_CONTENT_DIR the mod's own prepared
folder and BFE_BASE_CONTENT the game's prepared 2004 library (read, never
written). BFE_GAME_DIR is the game, as for the game's own preparation.

The run sees the game and the mod only: add-ons the player installed in the
game's folder are left out of it (BFE_SKIP_ADDONS). For replacement mods, a
temporary virtual `GameData` tree overlays the mod's files onto the game's
archives so the game folder and library stay untouched, prepares only the
affected parts (armies, shared data, shell/loading screens, worlds, sounds,
extra text tables), drops byte-identical library copies, and for pure
replacement mods prunes shared JSON manifests down to deltas for ordered overlay
composition. Finished steps are kept in `.prepare-mod.json`, so a stopped run
goes on where it was.
"""

import hashlib
import json
import os
import re
import shutil
import struct
import tempfile
import time
from pathlib import Path

import zero_addon
from zero_family import SWBF1, profile as zero_family_profile
from zero_locl import languages as locl_languages
from zero_lua import calls, data_path, load, mission_scripts, mission_setup
from zero_mod2 import RECEIPT, base_library, drop_library_copies, joined_archive, library_units, report_missing_maps, save, sound_problems
from zero_mod_replace import (SCRATCH, bad_archives, step_error, build_virtual_game, extra_string_archives,
                              extract_replaced_streams, load_replaces, merge_extra_strings, no_effect_notes, overlay_inventory,
                              prune_manifest_deltas, sound_affected_maps)
from zero_paths import GAME, PUBLIC, atomic_write, child, resolve
from zero_retry import replace, rmtree, unlink

RECEIPT_VERSION = 4
SHELL = ("common", "shell", "shell.json")
SOUND_INDEX = ("audio", "index.json")
NON_WORLD_DIRS = frozenset({"side", "sound", "load", "movies", "fpm", "common", "shell"})


def side_reads(chunk):
    """The armies a mission reads from its add-on (dc:SIDE) and the game (SIDE)."""
    own, stock = set(), set()
    for name, args in calls(load(chunk)):
        if name != "ReadDataFile" or not args or not isinstance(args[0], str):
            continue
        parts = data_path(args[0]).replace("\\", "/").lower().split(";", 1)[0].split("/")
        if len(parts) == 2 and parts[0] == "side" and parts[1].endswith(".lvl"):
            target = own if args[0][:3].lower() == "dc:" else stock
            target.add(parts[1][:-4])
    return own, stock


def join_shared_sides(shared, game, add_ons, folder):
    """A mod's classic and custom battles can use different archives for the
    same army. Keep the game's extra units and let the add-on override shared
    definitions, as the prepared library has one roster per army."""
    for side in sorted(shared):
        filename = f"{side}.lvl"
        stock = child(game, "SIDE", filename)
        sources = (child(addon.root, "SIDE", filename) for addon in add_ons)
        own = next((p for p in sources if p and p.is_file()), None)
        if own and stock and stock.is_file():
            if not zero_addon.readable_archive(own, game):
                continue
            folder.mkdir(exist_ok=True)
            (folder / filename).write_bytes(joined_archive(stock.read_bytes(), own.read_bytes()))


def library_sides(base):
    """The armies the library has prepared with units (lower case)."""
    found = set()
    for path in (base / "sides").glob("*/units.json"):
        try:
            if json.loads(path.read_bytes()).get("units"):
                found.add(path.parent.name.lower())
        except (OSError, ValueError, AttributeError):
            continue
    return found


def addon_mission_variant(path, add_ons):
    """An alternate mission.lvl shipped next to an add-on may be a choice
    of armies for that map alone. The active archive sits under its Data
    folder, with the correct root for dc: reads."""
    if not path or not add_ons:
        return None
    names = set(mission_scripts(path.read_bytes()))
    for addon in add_ons:
        active = child(addon.root, "mission.lvl")
        if active and names and names.issubset(mission_scripts(active.read_bytes())):
            return addon
    return None


def join_army_parts(root, game, folder, own, scripts):
    """A map with alternate armies can store the active team's soldiers
    separately from its vehicles. The 2004 loader looks up the team's first
    soldier under the faction name before reading the other archives."""
    from zero_odf import entity_classes
    from zero_shell import FACTION_SIDES, faction_of

    archives = {}
    for side in sorted(own):
        source = child(root, "SIDE", f"{side}.lvl")
        if zero_addon.readable_archive(source, game):
            archives[side] = (source, set(entity_classes(source.read_bytes())))
    parts = {}
    for chunk in scripts:
        setup = mission_setup(chunk)
        for key, team in setup["teams"].items():
            if key not in ("1", "2") or not team.get("name"):
                continue
            side = FACTION_SIDES.get(faction_of(team["name"]))
            if not side:
                continue
            units = {unit for unit, _ in team.get("classes", [])}
            for name in setup["sides"]:
                if name != side and name in archives and units.intersection(archives[name][1]):
                    parts.setdefault(side, set()).add(archives[name][0])
    for side, sources in parts.items():
        dest = folder / f"{side}.lvl"
        existing = dest if dest.is_file() else child(root, "SIDE", dest.name) or child(game, "SIDE", dest.name)
        if not zero_addon.readable_archive(existing, game):
            continue
        data = existing.read_bytes()
        for source in sorted(sources):
            data = joined_archive(data, source.read_bytes())
        folder.mkdir(exist_ok=True)
        dest.write_bytes(data)
        own.add(side)


def normalized_replacements(replaces):
    """Some distributions wrap the SIDE directory in another SIDE folder.
    Prefer explicit destinations when both versions are present."""
    normalized = {}
    for target, source in replaces.items():
        parts = target.split("/")
        if len(parts) == 3 and parts[:2] == ["side", "side"] and parts[2].endswith(".lvl"):
            target = "side/" + parts[2]
        normalized[target] = replaces.get(target, source)
    return normalized


def classify_replaces(replaces):
    """Group normalized 2004 replacement targets by the preparation steps they trigger."""
    sides = set()
    worlds = set()
    common = False
    shell_common = False
    shell_catalog = False
    shell_audio = False
    mission_lvl = False
    sound = False
    sound_archives = False

    for target in sorted(replaces):
        parts = target.split("/")
        if len(parts) == 2 and parts[0] == "side" and parts[1].endswith(".lvl"):
            sides.add(parts[1][:-4])
        elif parts[0] == "fpm" and len(parts) >= 3:
            # FPM/COM holds shared view models, not a SIDE/COM army.
            if parts[1] == "com":
                sides.update(("all", "imp", "cis", "rep"))
            else:
                sides.add(parts[1])
        elif target in ("common.lvl", "core.lvl") or (parts[0] == "common" and target.endswith(".lvl")):
            common = True
            shell_common = True
            if target == "core.lvl":
                shell_catalog = True
                sound = True
        elif target == "shell.lvl" or (parts[0] == "shell" and target.endswith(".lvl")):
            shell_common = True
            shell_catalog = True
        elif parts[0] in ("load", "movies"):
            shell_catalog = True
        elif target == "sound/shell.lvl":
            shell_audio = True
        elif target == "mission.lvl":
            mission_lvl = True
        elif parts[0] == "sound":
            sound = True
            if target.endswith(".lvl"):
                sound_archives = True
        elif len(parts) == 2 and parts[0] not in NON_WORLD_DIRS and parts[1].endswith(".lvl"):
            worlds.add(parts[1][:-4])

    return {
        "sides": sorted(sides),
        "worlds": sorted(worlds),
        "common": common,
        "shell_common": shell_common,
        "shell_catalog": shell_catalog,
        "shell_audio": shell_audio,
        "mission_lvl": mission_lvl,
        "sound": sound,
        "sound_archives": sound_archives,
        "extra_strings": [t for t, _ in extra_string_archives(replaces)],
    }


def changed_stock_maps(stock_lvl_pc, mod_lvl_pc, stock_maps):
    """Stock 2004 maps whose mission scripts in `mission.lvl` differ from the stock game."""
    stock_path = resolve(stock_lvl_pc, "mission.lvl")
    mod_path = resolve(mod_lvl_pc, "mission.lvl")
    if not (stock_path.is_file() and mod_path.is_file()):
        return []
    stock_scripts = {k.lower(): v for k, v in mission_scripts(stock_path.read_bytes()).items()}
    mod_scripts = {k.lower(): v for k, v in mission_scripts(mod_path.read_bytes()).items()}
    changed = {name for name, chunk in mod_scripts.items() if stock_scripts.get(name) != chunk}
    return sorted(m for m in stock_maps if any(name.startswith(m) for name in changed))


def mod_maps(add_ons, stock, scripts, roots, game=GAME):
    """The maps the mod's add-ons list (id -> add-on name) and why any are left out."""
    from prepare_check import archive_problem, map_problems
    maps, problems = {}, []
    for add_on in add_ons:
        core = child(add_on.root, "core.lvl")
        if core and archive_problem(core, game):
            problems.append(f"{add_on.name}: skipped unreadable text file core.lvl")
        mission = child(add_on.root, "mission.lvl")
        own = [add_on.script, mission] if mission else [add_on.script]
        broken = [found for found in (archive_problem(path, game) for path in own) if found]
        if broken:
            problems.append(f"{add_on.folder.name}: {broken[0]['message']}")
            continue
        try:
            entries = zero_addon.add_on_maps(add_on)
        except (OSError, ValueError, IndexError, struct.error) as error:
            problems.append(f"{add_on.folder.name}: its addme script could not be read ({error})")
            continue
        for entry in entries:
            map_id = entry["mapluafile"].lower()
            if map_id in stock:
                problems.append(f"{map_id}: has the name of one of the game's own maps")
                continue
            if map_id in maps:
                continue
            found = [p for p in map_problems(map_id, game, scripts, roots, add_on=True, optional=problems) if p]
            if found:
                problems.insert(0, f"Map left out: {map_id}. {found[0]['message']}")
                continue
            maps[map_id] = add_on.name
    return maps, problems


def map_entries(public, wanted):
    """The menu catalog's entries for the maps in `wanted`, in its order."""
    try:
        listed = json.loads(public.joinpath(*SHELL).read_bytes()).get("maps") or []
    except (OSError, ValueError, AttributeError):
        return []
    return [entry for entry in listed if isinstance(entry, dict) and entry.get("id") in wanted]


def battle_sides(entry, scripts, game=None, problems=None):
    """The armies a map's battles read: its teams in era order, then every army its missions read."""
    from prepare_check import battles_of
    sides = []
    required = set()
    for era in (entry.get("eras") or {}).values():
        sides += [team for team in era.get("teams") or [] if team]
    required.update(sides)
    for chunk in battles_of(entry["id"], scripts).values():
        try:
            setup = mission_setup(chunk)
            sides += setup["sides"]
            for team in setup["teams"].values():
                required.update(unit.split("_", 1)[0].lower() for unit, _ in team.get("classes", []))
        except Exception:  # noqa: BLE001 - one odd script must not stop the plan
            continue
    result = []
    for side in dict.fromkeys(sides):
        if game is not None and side not in required and not zero_addon.side_archive(side, game).is_file():
            if problems is not None and not any(f"SIDE/{side}.lvl" in p and entry["id"] in p for p in problems):
                problems.append(f"{entry['id']}: skipped missing auxiliary archive SIDE/{side}.lvl")
            continue
        result.append(side)
    return result


def write_root_catalog(public, base, entries):
    """The mod root's menu catalog: the library's, listing only the mod's maps (a battle on one of them is
    played from the mod root, which holds no other map). A map's flyover stays only when its movie is listed."""
    shell = json.loads(base.joinpath(*SHELL).read_bytes())
    movies = public / "common" / "shell" / "movies" / "manifest.json"
    try:
        listed = set((json.loads(movies.read_bytes()).get("movies") or {}).keys())
    except (OSError, ValueError, AttributeError):
        listed = set()
    kept = []
    for entry in entries:
        fly = entry.get("fly")
        name = fly.rsplit("/", 1)[-1].rsplit(".", 1)[0] if isinstance(fly, str) else None
        kept.append({**entry, "fly": fly if name in listed else None})
    shell["maps"] = kept
    target = public.joinpath(*SHELL)
    target.parent.mkdir(parents=True, exist_ok=True)
    temp = target.with_name("shell.json.part")
    temp.write_text(json.dumps(shell, indent=1) + "\n", encoding="utf-8")
    replace(temp, target)


def write_root_sound_index(public, base):
    """The mod root's sound index: the library's, with the entries the mod's maps wrote."""
    try:
        index = json.loads(base.joinpath(*SOUND_INDEX).read_bytes())
    except (OSError, ValueError):
        index = {}
    try:
        added = json.loads(public.joinpath(*SOUND_INDEX).read_bytes())
    except (OSError, ValueError):
        added = {}
    if not isinstance(index, dict):
        index = {}
    for field, rows in (added if isinstance(added, dict) else {}).items():
        if isinstance(rows, dict) and isinstance(index.get(field), dict):
            index[field].update(rows)
        else:
            index[field] = rows
    target = public.joinpath(*SOUND_INDEX)
    target.parent.mkdir(parents=True, exist_ok=True)
    temp = target.with_name("index.json.part")
    temp.write_text(json.dumps(index, indent=1, sort_keys=True), encoding="utf-8")
    replace(temp, target)


def mission_rows(entries, maps, finished):
    """The receipt's missions: each era of each of the mod's maps that prepared."""
    rows = []
    for entry in entries:
        map_id = entry["id"]
        for era, battle in (entry.get("eras") or {}).items():
            ready = f"map:{map_id}" in finished and bool(battle.get("extracted"))
            rows.append({"id": f"swbf1/{map_id}:{era}:conquest", "map": map_id, "era": era, "mode": "conquest",
                         "script": battle.get("mission") or map_id, "online": True, "addOn": maps.get(map_id),
                         "mapName": entry.get("name") or map_id.upper(), "modeName": "", "eraName": "",
                         "prepared": ready, "plays": ready})
    return rows


def check_battles(base, missions, problems):
    """A soldier may come from any loaded army. Check the finished indexes,
    including the library's, before declaring a primary team unavailable."""
    armies = {}
    for row in missions:
        if not row["plays"]:
            continue
        folder = PUBLIC / "maps" / row["map"]
        script = row["script"]
        world = json.loads((folder / "map.json").read_bytes())
        mission = world["missions"][script]["mission"]
        changed = False
        problems.extend(mission.get("problems", []))
        for pack in (folder / "vehicles" / script / "vehicles.json", folder / "environment/effects.json"):
            if pack.is_file():
                for note in json.loads(pack.read_bytes()).get("problems", []):
                    if note not in problems:
                        problems.append(note)
        sides = mission.get("sides", [])
        available = set()
        for side in sides:
            if side not in armies:
                root = PUBLIC if (PUBLIC / "sides" / side / "units.json").is_file() else base
                armies[side] = library_units(root, side)
            available.update(armies[side])
        for team in ("1", "2"):
            roster = (mission.get("teams", {}).get(team) or {}).get("classes", [])
            names = [name.lower() for name, _ in roster]
            if not names:
                problems.append(f"{row['mapName']} ({script}): team {team} has no soldiers listed in mission.lvl.")
                row["prepared"] = row["plays"] = False
                continue
            missing = set(names) - available
            if missing and not available.isdisjoint(names):
                # Both solo and network admission start with the first class.
                mission["teams"][team]["classes"] = [pair for pair in roster if pair[0].lower() in available]
                note = f"{script}: roster omits missing classes: {', '.join(sorted(missing))}"
                mission.setdefault("problems", []).append(note)
                problems.append(note)
                changed = True
            elif missing:
                files = ", ".join(f"SIDE/{side}.lvl" for side in sides)
                problems.append(f"{row['mapName']} ({script}): team {team} has no usable soldiers. "
                                f"Could not find {', '.join(names)} in {files or 'any army file'}.")
                row["prepared"] = row["plays"] = False
        if changed:
            atomic_write(folder / "map.json", json.dumps(world).encode(), "map")


def battle_notes(base, worlds, sides):
    """What the battles leave of the mod's own missions to play them (docs/mods-internals.md), one line
    a kind with its maps: `worlds` the mod's maps, `sides` the armies it replaces."""
    try:
        names = {entry["id"]: entry.get("name") for root in (base, PUBLIC)
                 for entry in json.loads(root.joinpath(*SHELL).read_bytes()).get("maps") or []}
    except (OSError, ValueError, KeyError, AttributeError):
        names = {}
    kinds = {"Mines and pickups at once are limited to 128 each": set(),
             "Soldiers the mod's armies leave out are not offered": set(),
             "Command posts without a spawn point are passed over for a first spawn": set()}
    pools, soldiers, points = kinds
    units = {}

    def army(side):
        if side not in units:
            units[side] = library_units(PUBLIC if (PUBLIC / "sides" / side / "units.json").is_file() else base, side)
        return units[side]

    listed = {path.parent.name: path for root in (base, PUBLIC) for path in root.glob("maps/*/map.json")}
    for map_id, path in sorted(listed.items()):
        try:
            world = json.loads(path.read_bytes())
        except (OSError, ValueError):
            continue
        missions = [battle.get("mission") or {} for battle in (world.get("missions") or {}).values()]
        if map_id in worlds:
            if any(sum((m.get("pools") or {}).get(key, usual) for key, usual in (("mine", 50), ("powerupitem", 25))) > 256
                   for m in missions):
                kinds[pools].add(map_id)
            spawns = world.get("spawns") or {}
            if any(spawns.get(post.get("spawnPath")) == [] for post in world.get("commandPosts") or []):
                kinds[points].add(map_id)
        for mission in missions:
            read = mission.get("sides") or []
            if not set(read).intersection(sides):
                continue
            held = set().union(*map(army, read))
            fielded = {name.lower() for team in ("1", "2")
                       for name, _ in ((mission.get("teams") or {}).get(team) or {}).get("classes") or []}
            if fielded - held:
                kinds[soldiers].add(map_id)
    notes = []
    for text, found in kinds.items():
        if found:
            shown = [names.get(map_id) or map_id.upper() for map_id in sorted(found)]
            more = f" and {len(shown) - 4} more" if len(shown) > 5 else ""
            notes.append(f"{text}: {', '.join(shown[:4] if more else shown)}{more}.")
    return notes


def _seed_common_metadata(public, base):
    """Seed bone and effect lists from the base library before running `extract.py --only common`
    so a standalone 2004 common replacement keeps all soldier/first-person clips and side effects."""
    out = public / "common"
    out.mkdir(parents=True, exist_ok=True)
    for name in ("anims.json", "anims_fp.json", "effects.json"):
        src = base / "common" / name
        dst = out / name
        if src.is_file() and not dst.is_file():
            shutil.copy2(src, dst)


def _replaces_stamp(replaces):
    rows = []
    for target, src in sorted(replaces.items()):
        try:
            st = src.stat()
            rows.append([target, st.st_size, int(st.st_mtime_ns)])
        except OSError:
            rows.append([target, 0, 0])
    return rows


def resume_key(replaces, maps, own, shared, worlds, audio_maps, sides, base):
    """What a run's finished steps were made from: a stopped run goes on only from the same."""
    from prepare import MAP_IMPORT_VERSION
    # An army the mod replaces also keeps classes only the library's holds (extract.playable_units).
    kept = {side: names for side in sorted(sides) if (names := zero_addon.library_classes(side, base))}
    return hashlib.sha256(json.dumps([
        RECEIPT_VERSION, MAP_IMPORT_VERSION,
        sorted(os.environ.get(zero_addon.MOD_ADDONS, "").split(os.pathsep)),
        _replaces_stamp(replaces),
        sorted(maps),
        sorted(own),
        *([sorted(shared)] if shared else []),
        sorted(worlds),
        audio_maps,
        *([kept] if kept else []),
    ], sort_keys=True).encode()).hexdigest()


def _extra_string_targets_with_locl(replaces):
    found = []
    for target, path in extra_string_archives(replaces):
        try:
            data = path.read_bytes()
        except OSError:
            continue
        if len(data) >= 8 and data[:4] == b"ucfb" and locl_languages(data):
            found.append(target)
    return found


def replacement_audio_maps(candidates, game, maps, replace_worlds):
    # The prepared sound index can include separately installed add-ons
    # (e.g. Jabba's Palace). Those worlds are absent from this mod's game.
    return [m for m in candidates if m not in maps and m not in replace_worlds
            and zero_addon.map_archive(m, game).is_file()]


def discard_interrupted_writes(root):
    """A killed writer can leave an unpublished file beside its output. It is never a mod asset."""
    for path in root.rglob("*.part"):
        if (re.fullmatch(r"\.bfe-[a-z-]+-[0-9a-f]{32}\.part|.+\.\d+\.part", path.name)
                and path.is_file()):
            unlink(path, missing_ok=True)


def prepare_mod(args):
    from prepare import Ran, addon_content_error, emit, plan_armies, remove_map, run_steps, run_tool, say, step, unusable, why
    from prepare_check import battles_of, mission_roots
    from zero_shell import archives, ia_maps

    base = base_library()
    if not base.joinpath(*SHELL).is_file():
        emit("error", message="Battlefront (2004) is not prepared.")
        return 2
    add_ons = zero_addon.mod_add_ons()
    replaces = normalized_replacements(load_replaces())
    variant = addon_mission_variant(replaces.get("mission.lvl"), add_ons)
    if variant:
        del replaces["mission.lvl"]
    if not add_ons and not replaces:
        emit("error", message="The mod has no add-on folder or replacement files to prepare.")
        return 2
    plan_armies(replaces)

    # The game and the mod only: the player's own installed add-ons stay out of the mod's run.
    mine = {add_on.folder for add_on in add_ons}
    installed = {add_on.name for add_on in zero_addon.add_ons(GAME, everything=True) if add_on.folder not in mine}
    os.environ["BFE_SKIP_ADDONS"] = ",".join(sorted(installed | zero_addon.skipped()))
    PUBLIC.mkdir(parents=True, exist_ok=True)
    receipt_path = PUBLIC / RECEIPT
    try:
        receipt = json.loads(receipt_path.read_bytes())
    except (OSError, ValueError):
        receipt = {}

    prof = zero_family_profile(SWBF1)
    plan = classify_replaces(replaces) if replaces else None
    contributed_strings = _extra_string_targets_with_locl(replaces) if replaces else []
    problems = no_effect_notes(replaces, SWBF1, contributed_strings=contributed_strings) if replaces else []

    bad = bad_archives(replaces, GAME)
    problems += bad.values()

    # A run that was stopped leaves its copy of the game's tree here, which would count as the mod's files.
    for left in PUBLIC.glob(f"{SCRATCH}*"):
        if left.is_dir() and not left.is_symlink():
            rmtree(left)
    if receipt.get("family") == SWBF1:
        discard_interrupted_writes(PUBLIC)
    scratch = Path(tempfile.mkdtemp(prefix=SCRATCH, dir=PUBLIC))
    try:
        if replaces:
            virt_root, active_lvl_pc = build_virtual_game(GAME, replaces, prof, scratch)
            tool_env = dict(os.environ, BFE_GAME_DIR=str(virt_root))
        else:
            active_lvl_pc = GAME
            tool_env = None

        def run_mod_tool(name, *arguments, prefix=""):
            return run_tool(name, *arguments, prefix=prefix, env=tool_env)

        stock = {map_id.lower() for map_id in ia_maps(archives(GAME)["shell"].read_bytes())}
        scripts, roots = zero_addon.missions(active_lvl_pc), mission_roots(active_lvl_pc)
        maps, addon_problems = mod_maps(add_ons, stock, scripts, roots, game=active_lvl_pc) if add_ons else ({}, [])
        problems.extend(addon_problems)
        if add_ons and not maps and not replaces:
            if not problems:
                for add_on in add_ons:
                    try:
                        listed = zero_addon.add_on_maps(add_on)
                    except (OSError, ValueError, IndexError, struct.error):
                        listed = []
                    if listed:
                        problems.append(f"{add_on.folder.name}: its setup script lists {len(listed)} "
                                        f"battle{'s' if len(listed) != 1 else ''}, but none could be used here.")
                    else:
                        problems.append(f"{add_on.folder.name}: its setup script adds no battles this version can find.")
            emit("error", message="No battle in this mod could be made ready to play.", problems=problems,
                 nothingToPrepare=True)
            save(receipt_path, {"version": RECEIPT_VERSION, "complete": False, "missions": [], "problems": problems,
                                "family": SWBF1, "nothingToPrepare": True})
            return 1

        own, stock_reads = set(), set()
        for map_id in maps:
            for name, chunk in battles_of(map_id, scripts).items():
                if roots.get(name) is None:
                    continue
                try:
                    addon_sides, game_sides = side_reads(chunk)
                    own.update(addon_sides)
                    stock_reads.update(game_sides)
                except Exception:  # noqa: BLE001 - its map step says what is wrong with it
                    continue
        shared = own & stock_reads
        if shared or variant:
            folder = scratch / "sides"
            join_shared_sides(shared, active_lvl_pc, add_ons, folder)
            if variant:
                chunks = [c for m in maps for n, c in battles_of(m, scripts).items() if roots.get(n) == variant.root]
                join_army_parts(variant.root, active_lvl_pc, folder, own, chunks)
            tool_env = dict(tool_env or os.environ)
            tool_env[zero_addon.MOD_SIDE_DIR] = folder.as_posix()
        os.environ[zero_addon.MOD_SIDES] = ",".join(sorted(own))
        if tool_env is not None:
            tool_env[zero_addon.MOD_SIDES] = os.environ[zero_addon.MOD_SIDES]
        have = library_sides(base)

        replace_worlds = set(plan["worlds"]) if plan else set()
        if plan and plan["mission_lvl"]:
            replace_worlds.update(changed_stock_maps(GAME, active_lvl_pc, stock))
        replace_worlds -= set(maps.keys())
        sublevel_hashes = set()
        if plan and plan["sound_archives"]:
            import zero_sound
            for target, path in sorted(replaces.items()):
                if target.startswith("sound/") and target.endswith(".lvl"):
                    try:
                        sublevel_hashes.update(zero_sound.archive_contents(path.read_bytes()).get("sublevels", {}).keys())
                    except (OSError, ValueError, KeyError):
                        pass
        affected = sound_affected_maps(replaces, base, sublevel_hashes) if plan and plan["sound"] else []
        audio_maps = replacement_audio_maps(affected, active_lvl_pc, maps, replace_worlds)

        inputs = resume_key(replaces, maps, own, shared, replace_worlds, audio_maps, plan["sides"] if plan else [], base)
        done = set(receipt.get("done") or []) if receipt.get("inputs") == inputs else set()
        state = {"version": RECEIPT_VERSION, "inputs": inputs, "done": [], "complete": False, "family": SWBF1}
        failures = []
        teams = set()
        skipped = set()

        def finish(item, result, started):
            key, phase, label, weight = item[:4]
            if result and key.startswith(("map:", "side:")) and unusable(key) and not (key.startswith("side:") and key[5:] not in teams):
                result = Ran(False, [unusable(key)])
            error = "" if result else step_error(key, bad, why(result))
            kind, _, name = key.partition(":")
            # Never publish a partial map or army. These steps are retried
            # on resume, and never hide a write failure or a bad replacement.
            if not result and addon_content_error(result) and (
                    (kind == "map" and name in maps) or (kind == "side" and name not in replaced_sides)
                    or (kind == "environment" and name in maps)):
                if kind == "map":
                    remove_map(name)
                elif kind == "side" and name and Path(name).name == name and name != "..":
                    rmtree(PUBLIC / "sides" / name, ignore_errors=True)
                elif kind == "environment" and name and Path(name).name == name and name != "..":
                    rmtree(PUBLIC / "maps" / name / "environment", ignore_errors=True)
                skipped.add(key)
                scope = f"SIDE/{name}.lvl" if kind == "side" else name
                fallback = f" Using the game's {scope} instead." if kind == "side" and name in have else ""
                problems.append(f"{scope}: skipped {kind} during preparation. {error}{fallback}")
                emit("step", key=key, status="done", phase=phase, label=label, weight=weight,
                     seconds=round(time.time() - started, 1))
                return
            if result:
                state["done"] = sorted(set(state["done"]) | {key})
                save(receipt_path, {**state, "missions": [], "problems": problems})
            else:
                failures.append({"id": key, "label": label, "error": error})
                problems[:] = [note for note in problems if not error.startswith(note)]  # said once
            emit("step", key=key, status="done" if result else "failed", phase=phase, label=label, weight=weight,
                 seconds=round(time.time() - started, 1), error=error)

        def run(steps_to_run):
            pending = []
            for item in steps_to_run:
                if item[0] in done:
                    state["done"] = sorted(set(state["done"]) | {item[0]})
                    emit("step", key=item[0], status="done", cached=True, phase=item[1], label=item[2], weight=item[3])
                else:
                    pending.append(item)
            save(receipt_path, {**state, "missions": [], "problems": problems})
            run_steps(pending, args.jobs, finish)

        all_map_ids = set(maps.keys()) | replace_worlds
        need_catalog = bool(maps) or bool(replace_worlds) or bool(plan and plan["shell_catalog"])
        entries = []
        steps = []
        if need_catalog:
            catalog = step("catalog", "core", "Reading the mod's maps", 1, True,
                           lambda: run_mod_tool("zero_shell.py", "--catalog"))
            entries = map_entries(PUBLIC, all_map_ids) if "catalog" in done and all_map_ids else []
            if "catalog" not in done or (all_map_ids and not entries):
                # The rest is planned once the maps are known: this alone is not the whole.
                emit("plan", more=True, total=1, steps=[dict(key="catalog", phase="core", label=catalog[2], weight=1, available=True)])
                done.discard("catalog")
                run([catalog])
                entries = map_entries(PUBLIC, all_map_ids) if all_map_ids else []
                if "catalog" in state["done"]:
                    done.add("catalog")
            steps.append(catalog)

        sides = {}
        for entry in entries:
            sides[entry["id"]] = battle_sides(entry, scripts, active_lvl_pc, problems)
            teams.update(team for era in (entry.get("eras") or {}).values() for team in era.get("teams") or [] if team)
        replaced_sides = list(plan["sides"]) if plan else []
        # Non-playable side archives also contain props, turrets and
        # vehicles. Require soldiers for armies that actually field them.
        teams.update(have.intersection(replaced_sides))

        wanted = []
        for map_id, map_sides in sides.items():
            for side in map_sides:
                if side in wanted or (side not in own and side in have):
                    continue
                if map_id in maps and not zero_addon.readable_archive(zero_addon.side_archive(side, active_lvl_pc), active_lvl_pc):
                    if side in have:
                        problems.append(f"{map_id}: using the game's SIDE/{side}.lvl instead of the add-on's unreadable army.")
                    continue
                wanted.append(side)
        for side in replaced_sides:
            if side not in wanted:
                wanted.append(side)
        for side in wanted:
            after_cat = ("catalog",) if need_catalog else ()
            steps.append(step(f"side:{side}", "core", f"{side.upper()} units", 3, True,
                              lambda side=side: run_mod_tool("extract.py", "--only", "side", "--side", side, prefix=f"[{side}] "),
                              after=after_cat))

        for entry in entries:
            map_id = entry["id"]
            side_args = [arg for side in sides[map_id] for arg in ("--side", side)]
            steps.append(step(f"map:{map_id}", "core", entry.get("name") or map_id, 4 + len(sides[map_id]), True,
                              lambda map_id=map_id, side_args=side_args: run_mod_tool(
                                  "extract.py", map_id, *side_args, "--skip-shared", prefix=f"[{map_id}] "),
                              after=("catalog",)))

        if plan and plan["common"]:
            def run_common():
                _seed_common_metadata(PUBLIC, base)
                return run_mod_tool("extract.py", "--only", "common")
            steps.append(step("common", "core", "Shared data", 3, True, run_common, after=("side:",)))
        if plan and plan["shell_common"]:
            after_common = ("common",) if any(s[0] == "common" for s in steps) else ()
            steps.append(step("shell-common", "core", "Menu art and text", 2, True,
                              lambda: run_mod_tool("zero_shell.py", "--common"), after=after_common))
        if plan and plan["shell_audio"]:
            steps.append(step("shell-audio", "core", "Menu audio", 2, True,
                              lambda: run_mod_tool("zero_shell.py", "--audio")))
        if plan and plan["sound_archives"]:
            def run_streams():
                extract_replaced_streams(replaces, base, PUBLIC)
                return Ran(True, [])
            steps.append(step("sound-streams", "core", "Sound streams", 2, True, run_streams))
        for map_id in audio_maps:
            steps.append(step(f"audio:{map_id}", "core", f"{map_id} sound", 2, True,
                              lambda map_id=map_id: run_mod_tool("extract.py", map_id, "--only", "audio",
                                                                 prefix=f"[{map_id}] ")))
        if contributed_strings:
            after_str = tuple(k for k in ("common", "shell-common") if any(s[0] == k for s in steps))

            def run_strings():
                try:
                    merge_extra_strings(replaces, PUBLIC, base, SWBF1)
                    return Ran(True, [])
                except Exception as error:  # noqa: BLE001 - report step failure cleanly
                    return Ran(False, [str(error)])
            steps.append(step("strings", "core", "Extra text tables", 1, True, run_strings, after=after_str))

        if entries:
            steps.append(step("catalog-update", "core", "Marking the maps ready", 1, True,
                              lambda: run_mod_tool("zero_shell.py", "--catalog"), after=("map:", "side:")))
            for entry in entries:
                map_id = entry["id"]
                steps.append(step(f"environment:{map_id}", "core", f"{map_id} effects", 1, True,
                                  lambda m=map_id: run_mod_tool("zero_environment.py", m)
                                  if f"map:{m}" not in skipped else Ran(True), after=(f"map:{map_id}",)))

        if not steps:
            if not problems:
                problems.append("Nothing in its files could be prepared by this version.")
            emit("error", message="Nothing in this mod could be made ready to play.", problems=problems,
                 nothingToPrepare=True)
            save(receipt_path, {"version": RECEIPT_VERSION, "complete": False, "missions": [], "problems": problems,
                                "family": SWBF1, "nothingToPrepare": True})
            return 1

        emit("plan", total=sum(s[3] for s in steps), steps=[
            dict(key=k, phase=p, label=label, weight=w, available=a) for k, p, label, w, a, *_ in steps])
        if entries and any(key.startswith(("map:", "side:")) and key not in done for key, *_ in steps):
            done.discard("catalog-update")
            done.difference_update(f"environment:{entry['id']}" for entry in entries)
        run(steps)
    finally:
        rmtree(scratch, ignore_errors=True)
        rmtree(PUBLIC / ".locks", ignore_errors=True)

    finished = set(state["done"])
    addon_entries = map_entries(PUBLIC, maps) if maps else []
    missions = mission_rows(addon_entries, maps, finished)
    problems.extend(sound_problems(PUBLIC, finished))
    lost = False
    if not failures:
        check_battles(base, missions, problems)
        lost = report_missing_maps(maps, missions, problems)
        problems.extend(note for note in battle_notes(base, set(maps) | replace_worlds, replaced_sides) if note not in problems)
    complete = not failures and all(s[0] in finished or s[0] in skipped for s in steps)
    nothing = complete and bool(add_ons) and not replaces and not any(row["plays"] for row in missions)
    if nothing:
        emit("error", message="No battle in this mod could be made ready to play.", problems=problems,
             nothingToPrepare=True)
        complete = False
    overlay_files, replaced_banks = [], []
    if complete:
        if maps:
            playable = {row["script"] for row in missions if row["plays"]}
            for entry in addon_entries:
                for era in entry["eras"].values():
                    era["extracted"] = era.get("mission") in playable
                entry["extracted"] = any(era["extracted"] for era in entry["eras"].values())
            # A cancelled install can resume even after the tools finish.
            # Never use the filtered menu as the next run's list of inputs.
            if skipped or lost or any(not row["plays"] for row in missions):
                state["done"] = sorted(finished - {"catalog", "catalog-update"})
                save(receipt_path, {**state, "missions": missions, "problems": problems})
            write_root_catalog(PUBLIC, base, [entry for entry in addon_entries if entry["extracted"]])
            write_root_sound_index(PUBLIC, base)
        say(f"mod: {drop_library_copies(PUBLIC, base) // (1024 * 1024)} MB the library already holds left to it")
        if replaces and not add_ons:
            prune_manifest_deltas(PUBLIC, base, SWBF1)
        overlay_files, replaced_banks = overlay_inventory(PUBLIC)
    save(receipt_path, {**state, "complete": complete, "missions": missions, "problems": problems,
                        "failures": failures, "overlayFiles": overlay_files, "replacedBanks": replaced_banks,
                        "nothingToPrepare": nothing})
    for problem in problems:
        say(f"mod: {problem}")
    if not nothing:
        emit("finished", failed=[f["id"] for f in failures], failures=failures, addOnFailures=[],
             missions=sum(row["plays"] for row in missions))
    return 0 if complete else 1
