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
import shutil
import struct
import tempfile
import time
from pathlib import Path

import zero_addon
from zero_family import SWBF1, profile as zero_family_profile
from zero_locl import languages as locl_languages
from zero_lua import calls, data_path, load, mission_scripts, mission_setup
from zero_mod2 import RECEIPT, base_library, drop_library_copies, save
from zero_mod_replace import (build_virtual_game, extra_string_archives, extract_replaced_streams,
                              load_replaces, merge_extra_strings, no_effect_notes, overlay_inventory,
                              prune_manifest_deltas, sound_affected_maps)
from zero_paths import GAME, PUBLIC, child, resolve
from zero_retry import replace, rmtree

RECEIPT_VERSION = 2
SHELL = ("common", "shell", "shell.json")
SOUND_INDEX = ("audio", "index.json")
NON_WORLD_DIRS = frozenset({"side", "sound", "load", "movies", "fpm", "common", "shell"})


def own_sides(chunk):
    """The armies a mission reads from its own add-on ("dc:SIDE\\<army>.lvl"), lower case."""
    found = set()
    for name, args in calls(load(chunk)):
        if name != "ReadDataFile" or not args or not isinstance(args[0], str) or args[0][:3].lower() != "dc:":
            continue
        parts = data_path(args[0]).replace("\\", "/").lower().split(";", 1)[0].split("/")
        if len(parts) == 2 and parts[0] == "side" and parts[1].endswith(".lvl"):
            found.add(parts[1][:-4])
    return found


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
        own = [add_on.script] + [path for path in (child(add_on.root, name) for name in ("mission.lvl", "core.lvl")) if path]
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
            found = [p for p in map_problems(map_id, game, scripts, roots, add_on=True) if p]
            if found:
                problems.append(f"{map_id}: {found[0]['message']}")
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


def battle_sides(entry, scripts):
    """The armies a map's battles read: its teams in era order, then every army its missions read."""
    from prepare_check import battles_of
    sides = []
    for era in (entry.get("eras") or {}).values():
        sides += [team for team in era.get("teams") or [] if team and team not in sides]
    for chunk in battles_of(entry["id"], scripts).values():
        try:
            sides += [side for side in mission_setup(chunk)["sides"] if side not in sides]
        except Exception:  # noqa: BLE001 - one odd script must not stop the plan
            continue
    return sides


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


def prepare_mod(args):
    from prepare import Ran, emit, run_steps, run_tool, say, step, unusable, why
    from prepare_check import mission_roots
    from zero_shell import archives, ia_maps

    base = base_library()
    if not base.joinpath(*SHELL).is_file():
        emit("error", message="Battlefront (2004) is not prepared.")
        return 2
    add_ons = zero_addon.mod_add_ons()
    replaces = load_replaces()
    if not add_ons and not replaces:
        emit("error", message="The mod has no add-on folder or replacement files to prepare.")
        return 2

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

    scratch = Path(tempfile.mkdtemp(prefix="replace-", dir=PUBLIC))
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
            emit("error", message="The mod offers no map this engine can prepare.", problems=problems)
            save(receipt_path, {"version": RECEIPT_VERSION, "complete": False, "missions": [], "problems": problems,
                                "family": SWBF1})
            return 1

        own = set()
        for name, chunk in scripts.items():
            if roots.get(name) is not None and any(name.lower().startswith(map_id) for map_id in maps):
                try:
                    own |= own_sides(chunk)
                except Exception:  # noqa: BLE001 - its map step says what is wrong with it
                    continue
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
        audio_maps = [
            m for m in (sound_affected_maps(replaces, base, sublevel_hashes) if plan and plan["sound"] else [])
            if m not in maps and m not in replace_worlds
        ]

        inputs = hashlib.sha256(json.dumps([
            RECEIPT_VERSION,
            sorted(os.environ.get(zero_addon.MOD_ADDONS, "").split(os.pathsep)),
            _replaces_stamp(replaces),
            sorted(maps),
            sorted(own),
            sorted(replace_worlds),
            audio_maps,
        ], sort_keys=True).encode()).hexdigest()
        done = set(receipt.get("done") or []) if receipt.get("inputs") == inputs else set()
        state = {"version": RECEIPT_VERSION, "inputs": inputs, "done": [], "complete": False, "family": SWBF1}
        failures = []
        teams = set()

        def finish(item, result, started):
            key, phase, label, weight = item[:4]
            if result and key.startswith(("map:", "side:")) and unusable(key) and not (key.startswith("side:") and key[5:] not in teams):
                result = Ran(False, [unusable(key)])
            if result:
                state["done"] = sorted(set(state["done"]) | {key})
                save(receipt_path, {**state, "missions": [], "problems": problems})
            else:
                failures.append({"id": key, "label": label, "error": why(result)})
            emit("step", key=key, status="done" if result else "failed", phase=phase, label=label, weight=weight,
                 seconds=round(time.time() - started, 1))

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
                emit("plan", total=1, steps=[dict(key="catalog", phase="core", label=catalog[2], weight=1, available=True)])
                done.discard("catalog")
                run([catalog])
                entries = map_entries(PUBLIC, all_map_ids) if all_map_ids else []
                if "catalog" in state["done"]:
                    done.add("catalog")
            steps.append(catalog)

        sides = {}
        for entry in entries:
            sides[entry["id"]] = battle_sides(entry, scripts)
            teams.update(team for era in (entry.get("eras") or {}).values() for team in era.get("teams") or [] if team)
        replaced_sides = list(plan["sides"]) if plan else []
        teams.update(replaced_sides)

        wanted = []
        for map_sides in sides.values():
            wanted += [side for side in map_sides if side not in wanted and (side in own or side not in have)]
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
            steps.append(step("environment", "core", "Fountains, steam and fires", 1, True,
                              lambda: run_mod_tool("zero_environment.py", *[e["id"] for e in entries]), after=("map:", "side:")))

        if not steps:
            emit("error", message="The mod offers no map or replacement this engine can prepare.", problems=problems)
            save(receipt_path, {"version": RECEIPT_VERSION, "complete": False, "missions": [], "problems": problems,
                                "family": SWBF1})
            return 1

        emit("plan", total=sum(s[3] for s in steps), steps=[
            dict(key=k, phase=p, label=label, weight=w, available=a) for k, p, label, w, a, *_ in steps])
        if entries and any(key.startswith(("map:", "side:")) and key not in done for key, *_ in steps):
            done.discard("catalog-update")
            done.discard("environment")
        run(steps)
    finally:
        rmtree(scratch, ignore_errors=True)
        rmtree(PUBLIC / ".locks", ignore_errors=True)

    finished = set(state["done"])
    addon_entries = map_entries(PUBLIC, maps) if maps else []
    missions = mission_rows(addon_entries, maps, finished)
    complete = not failures and all(s[0] in finished for s in steps)
    overlay_files, replaced_banks = [], []
    if complete:
        if maps:
            write_root_catalog(PUBLIC, base, addon_entries)
            write_root_sound_index(PUBLIC, base)
        say(f"mod: {drop_library_copies(PUBLIC, base) // (1024 * 1024)} MB the library already holds left to it")
        if replaces and not add_ons:
            prune_manifest_deltas(PUBLIC, base, SWBF1)
        overlay_files, replaced_banks = overlay_inventory(PUBLIC)
    save(receipt_path, {**state, "complete": complete, "missions": missions, "problems": problems,
                        "failures": failures, "overlayFiles": overlay_files, "replacedBanks": replaced_banks})
    for problem in problems:
        say(f"mod: {problem}")
    emit("finished", failed=[f["id"] for f in failures], failures=failures, addOnFailures=[], missions=len(missions))
    return 0 if complete else 1
