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
"""

import hashlib
import json
import os
import tempfile
import threading
import time
from pathlib import Path

import zero_addon
from zero_family import SWBF2, read_addon_listing, read_mission_manifest, read_script_globals
from zero_family import profile as zero_family_profile
from zero_locl import languages as locl_languages
from zero_mission2 import (LIST_GLOBALS, MISSION_LIST, PREPARED_VERSION, list_missions, listed_missions,
                           mission_archive, mission_assets)
from zero_mod_replace import (build_virtual_game, extra_string_archives, extract_replaced_streams,
                              load_replaces, merge_extra_strings, no_effect_notes, overlay_inventory,
                              prune_manifest_deltas, sound_affected_maps)
from zero_paths import GAME, PUBLIC, child, resolve
from zero_retry import replace, rmtree

RECEIPT = ".prepare-mod.json"
# 2: untextured surfaces get a white stand-in (extract_swbf2.UNTEXTURED); 3: a soldier rooted at
# another dummy gets its root named DummyRoot (extract_swbf2._soldier_root_named);
# 4: replacement mod preparation, manifest deltas, overlayFiles and replacedBanks.
RECEIPT_VERSION = 4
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
    """Ordered unique unit and package names the library prepared for `side`."""
    try:
        doc = json.loads((base / "sides" / side / "units.json").read_bytes())
    except (OSError, ValueError):
        return []
    if not isinstance(doc, dict):
        return []
    found = []
    for name in doc.get("requested") or []:
        if isinstance(name, str) and name.lower() not in found:
            found.append(name.lower())
    units = doc.get("units")
    if isinstance(units, dict):
        for name in units:
            if isinstance(name, str) and name.lower() not in found:
                found.append(name.lower())
    return found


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


def classify_replaces(replaces):
    """Group normalized 2005 replacement targets by the preparation steps they trigger."""
    sides = set()
    fpm_sides = set()
    worlds = set()
    common = False
    hud = False
    loading = False
    firstperson = False
    mission_lvl = False
    sound = False
    sound_archives = False

    for target in sorted(replaces):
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
        elif parts[0] == "sound":
            sound = True
            if target.endswith(".lvl"):
                sound_archives = True
        elif len(parts) == 2 and parts[0] not in NON_WORLD_DIRS and parts[1].endswith(".lvl"):
            worlds.add(parts[1][:-4])

    return {
        "sides": sorted(sides),
        "fpm_sides": sorted(fpm_sides),
        "worlds": sorted(worlds),
        "common": common,
        "hud": hud,
        "loading": loading,
        "firstperson": firstperson,
        "mission_lvl": mission_lvl,
        "sound": sound,
        "sound_archives": sound_archives,
        "extra_strings": [t for t, _ in extra_string_archives(replaces)],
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


def addon_missions(add_on, tables, stock_maps):
    """The missions one add-on offers: list_missions rows for the entries its addme script appends,
    those its mission.lvl holds and (when it declares any) declares with AddDownloadableContent, and
    the reasons the others are left out."""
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
    for row in list_missions({**tables, **{name: lists.get(name) or [] for name in ADDON_LISTS}}):
        if row["script"] not in held:
            problems.append(f"{row['script']}: listed by {add_on.name} but not in its mission.lvl")
        elif declared and row["script"] not in declared:
            continue
        elif row["map"] in stock_maps:
            problems.append(f"{row['script']}: map {row['map']} has the name of one of the game's own maps")
        else:
            rows.append({**row, "addOn": add_on.name})
    return rows, problems


def dc_sides(manifest):
    """The armies a mission reads from its own add-on ("dc:SIDE\\\\<army>.lvl"), lower case."""
    found = set()
    for call in (manifest or {}).get("calls", []):
        args = call.get("args") or []
        if call.get("name", call.get("function")) != "ReadDataFile" or not args or not isinstance(args[0], str):
            continue
        path = args[0].replace("\\", "/").lower().split(";", 1)[0]
        parts = path[3:].split("/") if path.startswith("dc:") else []
        if len(parts) == 2 and parts[0] == "side" and parts[1].endswith(".lvl"):
            found.add(parts[1][:-4])
    return found


def text(locl, key, fallback):
    """A text table's wording for `key` (its tables are keyed by the key's FNV-1a hash), else `fallback`."""
    from zero_hash import fnv1a
    found = locl.get(fnv1a(key)) if isinstance(key, str) else None
    return found.strip() if isinstance(found, str) and found.strip() else fallback


def game_sides(manifest):
    """The armies a mission reads from the game's own folder ("SIDE\\<army>.lvl"), lower case."""
    found = set()
    for call in (manifest or {}).get("calls", []):
        args = call.get("args") or []
        if call.get("name", call.get("function")) != "ReadDataFile" or not args or not isinstance(args[0], str):
            continue
        parts = args[0].replace("\\", "/").lower().split(";", 1)[0].split("/")
        if len(parts) == 2 and parts[0] == "side" and parts[1].endswith(".lvl"):
            found.add(parts[1][:-4])
    return found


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


def drop_library_copies(root, base):
    """Remove the files a run wrote that the library has byte for byte at the same place (the game's own
    voice-over streams, for one): a battle reads the mod's folder over the library, so it reads the same
    bytes either way. Returns the bytes freed."""
    freed = 0
    for path in sorted((p for p in root.rglob("*") if p.is_file()), reverse=True):
        rel = path.relative_to(root)
        if rel.as_posix() in (RECEIPT, ".prepare.lock", ".bfe-family.json"):
            continue
        if same_file(path, base / rel):
            freed += path.stat().st_size
            path.unlink()
    for folder in sorted((p for p in root.rglob("*") if p.is_dir()), key=lambda p: len(p.parts), reverse=True):
        try:
            folder.rmdir()
        except OSError:
            pass
    return freed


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
    from prepare import Ran, emit, run_steps, run_tool, say, step, why
    from zero_hud2 import write_hud_files
    from zero_load2 import write_loading_screen

    base = base_library()
    PUBLIC.mkdir(parents=True, exist_ok=True)
    receipt_path = PUBLIC / RECEIPT
    try:
        receipt = json.loads(receipt_path.read_bytes())
    except (OSError, ValueError):
        receipt = {}
    add_ons = zero_addon.mod_add_ons()
    replaces = load_replaces()
    if not add_ons and not replaces:
        emit("error", message="The mod has no add-on folder or replacement files to prepare.")
        return 2

    prof = zero_family_profile()
    # Stock listing always reads the retail game's shell.lvl so a replacement shell.lvl cannot break it.
    script, archive = MISSION_LIST
    tables = read_script_globals(resolve(GAME, archive), script, LIST_GLOBALS)
    stock_listed = listed_missions(GAME)
    stock_maps = {row["map"] for row in stock_listed}
    stock_by_map = {}
    for row in stock_listed:
        stock_by_map.setdefault(row["map"], []).append(row)

    rows, problems = [], []
    for add_on in add_ons:
        try:
            found, left_out = addon_missions(add_on, tables, stock_maps)
        except (OSError, ValueError, RuntimeError) as error:
            problems.append(f"{add_on.name}: its addme script could not be read ({error})")
            continue
        rows.extend(row for row in found if row["script"] not in {r["script"] for r in rows})
        problems.extend(left_out)

    plan = classify_replaces(replaces) if replaces else None
    contributed_strings = _extra_string_targets_with_locl(replaces) if replaces else []
    if replaces:
        problems.extend(no_effect_notes(replaces, SWBF2, contributed_strings=contributed_strings))

    if add_ons and not rows and not replaces:
        emit("error", message="The mod offers no mission this engine can prepare.", problems=problems)
        save(receipt_path, {"version": RECEIPT_VERSION, "swbf2Version": PREPARED_VERSION, "complete": False,
                            "missions": [], "problems": problems, "family": SWBF2})
        return 1

    by_map = {}
    for row in rows:
        by_map.setdefault(row["map"], []).append(row)
    scratch = Path(tempfile.mkdtemp(prefix="manifests-", dir=PUBLIC))
    install_lock = threading.Lock()
    try:
        if replaces:
            virt_root, active_lvl_pc = build_virtual_game(GAME, replaces, prof, scratch)
        else:
            virt_root = None
            active_lvl_pc = GAME

        manifests, own, stock, sides, recorded = {}, set(), set(), {}, []
        for map_id, map_rows in by_map.items():
            manifests[map_id] = []
            for row in map_rows:
                try:
                    manifest = read_mission_manifest(mission_archive(map_id), row["script"])
                except (OSError, ValueError, RuntimeError) as error:
                    problems.append(f"{row['script']}: its setup could not be recorded ({error})")
                    continue
                manifests[map_id].append(manifest)
                recorded.append(row)
                own |= dc_sides(manifest)
                stock |= game_sides(manifest)
                for side, names in mission_assets(manifest, map_id)["sides"].items():
                    units = sides.setdefault(side, [])
                    units.extend(name for name in names if name not in units)

        # Replacement worlds and stock maps whose scripts in mission.lvl changed.
        replace_worlds = set(plan["worlds"]) if plan else set()
        if plan and plan["mission_lvl"]:
            replace_worlds.update(changed_stock_maps(GAME, active_lvl_pc, stock_listed))
        replace_worlds -= set(by_map.keys())
        active_mission_lvl = resolve(active_lvl_pc, "mission.lvl")
        replace_map_manifests = {}
        extra_needed_sides = {}
        for map_id in sorted(replace_worlds):
            map_rows = stock_by_map.get(map_id) or []
            if not map_rows:
                problems.append(f"{map_id}: no stock mission uses this world archive.")
                continue
            recorded_for_map = []
            for row in map_rows:
                try:
                    manifest = read_mission_manifest(active_mission_lvl, row["script"])
                except (OSError, ValueError, RuntimeError) as error:
                    problems.append(f"{row['script']}: its setup could not be recorded ({error})")
                    continue
                recorded_for_map.append(manifest)
                for side, names in mission_assets(manifest, map_id)["sides"].items():
                    units = extra_needed_sides.setdefault(side, [])
                    for raw_name in names:
                        cleaned = clean_unit_name(raw_name)
                        if cleaned and cleaned not in units:
                            units.append(cleaned)
            if recorded_for_map:
                replace_map_manifests[map_id] = recorded_for_map

        # Sound replacements: identify affected stock maps before building steps.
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
        if plan and plan["sound"]:
            for map_id in sound_affected_maps(replaces, base, sublevel_hashes):
                if map_id in by_map or map_id in replace_map_manifests:
                    continue
                map_rows = stock_by_map.get(map_id) or []
                recorded_for_map = []
                for row in map_rows:
                    try:
                        recorded_for_map.append(read_mission_manifest(active_mission_lvl, row["script"]))
                    except (OSError, ValueError, RuntimeError) as error:
                        problems.append(f"{row['script']}: its sound setup could not be recorded ({error})")
                if recorded_for_map:
                    audio_only_maps[map_id] = recorded_for_map

        # The armies read with "dc:" are the add-on's own, before the game's (tools/zero_addon.py);
        # one read from both is the game's archive and the add-on's joined.
        os.environ[zero_addon.MOD_SIDES] = ",".join(sorted(own))
        joined = scratch / "sides"
        joined.mkdir()
        os.environ[zero_addon.MOD_SIDE_DIR] = str(joined)
        for side in sorted(own & stock):
            game_archive = child(active_lvl_pc, prof.side_dir, f"{side}.lvl")
            os.environ[zero_addon.MOD_SIDE_DIR] = ""
            mine = zero_addon.side_archive(side, active_lvl_pc)
            os.environ[zero_addon.MOD_SIDE_DIR] = str(joined)
            if game_archive and mine and mine.is_file():
                (joined / f"{side}.lvl").write_bytes(joined_archive(game_archive.read_bytes(), mine.read_bytes()))
        parents = [zero_addon.side_archive(side, active_lvl_pc) for side in sorted(stock - own)]
        os.environ["BFE_MOD_PARENTS"] = os.pathsep.join(str(p) for p in parents if p and p.is_file())

        # Sides to prepare: add-on sides + replaced sides + sides needing new classes from changed missions.
        replaced_sides = set(plan["sides"]) if plan else set()
        prepare_sides = {}
        for side, names in sides.items():
            have = library_units(base, side)
            if side in own or side in replaced_sides or not have or any(n.lower() not in have for n in names):
                prepare_sides[side] = list(names)
        for side in sorted(replaced_sides):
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

        inputs = hashlib.sha256(json.dumps([
            RECEIPT_VERSION,
            PREPARED_VERSION,
            sorted(os.environ.get(zero_addon.MOD_ADDONS, "").split(os.pathsep)),
            _replaces_stamp(replaces),
            [m for ms in manifests.values() for m in ms],
            [m for ms in replace_map_manifests.values() for m in ms],
            sorted(audio_only_maps.keys()),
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

        # Map + effects steps for add-on maps and replacement worlds.
        all_map_manifests = {**manifests, **replace_map_manifests}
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

        # First-person arms (for add-on sides, replaced sides/fpm, or replaced common/ingame).
        need_fp = bool(sides) or bool(plan and plan["firstperson"])
        if need_fp:
            fp_all_sides = bool(plan and any(t in replaces for t in ("common.lvl", "ingame.lvl")))
            fp_target_sides = sorted(set(sides.keys()) | replaced_sides | set(plan["fpm_sides"] if plan else ()))

            def first_person(work):
                flags = []
                if fp_all_sides:
                    merged_sides = all_library_sides(base)
                    for side, names in sides.items():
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
                        wanted = sides.get(side) or sorted(units)
                        kept = [n for n in dict.fromkeys(n.lower() for n in wanted) if n in units]
                        if kept:
                            flags += ["--side", side, *[x for n in kept for x in ("--unit", n)]]
                return tool(work, "zero_fp2.py", "--game", active_lvl_pc, "--out", work, *flags) if flags else Ran(True, [])
            steps.append(step("firstperson", "core", "First-person arms", 2, True, in_work(first_person), after=("side:",)))

        # Shared common, HUD, loading screens, sounds, and extra localization tables.
        if plan and plan["common"]:
            steps.append(step("common", "core", "Shared data", 3, True, in_work(
                lambda work: tool(work, "extract.py", "--only", "common"))))
        if plan and plan["hud"]:
            def run_hud(work):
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
        if contributed_strings:
            after_keys = tuple(k for k in ("common", "hud") if any(s[0] == k for s in steps))

            def run_strings():
                try:
                    with install_lock:
                        merge_extra_strings(replaces, PUBLIC, base, SWBF2)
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
            if result:
                state["done"] = sorted(set(state["done"]) | {key})
                save(receipt_path, {**state, "missions": [], "problems": problems, "family": SWBF2})
            else:
                failures.append({"id": key, "label": label, "error": why(result)})
            emit("step", key=key, status="done" if result else "failed", phase=phase, label=label, weight=weight,
                 seconds=round(time.time() - started, 1))

        pending = []
        for item in steps:
            if item[0] in done:
                emit("step", key=item[0], status="done", cached=True, phase=item[1], label=item[2], weight=item[3])
            else:
                pending.append(item)
        save(receipt_path, {**state, "missions": [], "problems": problems, "family": SWBF2})
        run_steps(pending, args.jobs, finish)
        locl = zero_addon.localization(active_lvl_pc, first=True)
    finally:
        rmtree(scratch, ignore_errors=True)
        rmtree(PUBLIC / ".locks", ignore_errors=True)

    finished = set(state["done"])
    missions = []
    for row in recorded:
        ready = f"map:{row['map']}" in finished and f"effects:{row['map']}" in finished
        missions.append({"id": f"swbf2/{row['map']}:{row['era']}:{row['mode']}",
                         **{k: row[k] for k in ("map", "era", "mode", "script", "online", "addOn")},
                         "mapName": map_name(locl, row["map"]), "modeName": text(locl, row.get("modeName"), row["mode"]),
                         "eraName": text(locl, row.get("eraName"), row["era"]), "prepared": ready, "plays": ready})
    complete = not failures and all(s[0] in finished for s in steps)
    overlay_files, replaced_banks = [], []
    if complete:
        say(f"mod: {drop_library_copies(PUBLIC, base) // (1024 * 1024)} MB the library already holds left to it")
        if replaces and not add_ons:
            prune_manifest_deltas(PUBLIC, base, SWBF2)
        overlay_files, replaced_banks = overlay_inventory(PUBLIC)
    save(receipt_path, {**state, "complete": complete, "missions": missions, "problems": problems,
                        "failures": failures, "family": SWBF2,
                        "overlayFiles": overlay_files, "replacedBanks": replaced_banks})
    for problem in problems:
        say(f"mod: {problem}")
    emit("finished", failed=[f["id"] for f in failures], failures=failures, addOnFailures=[], missions=len(missions))
    return 0 if complete else 1
