"""Asset requests recorded while running Battlefront II mission setup."""

from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import subprocess
import tempfile
import threading

import zero_memory
import zero_outputs2 as products
import zero_textures2 as textures

from zero_family import SWBF2, profile, read_mission_manifest, read_script_globals
from zero_paths import GAME, resolve
from zero_retry import replace, rmdir, rmtree, unlink


PREPARED_VERSION = json.loads(Path(__file__).with_name("content-version.json").read_bytes())["swbf2"]
# The generation from which maps' prepared files need no update for the
# skinned ground-hull rigs change.
MAPS_CURRENT_VERSION = 13
# The generation from which an army's step writes its ground vehicles' rigs
# with multi-bone hard skins intact (sides/<side>/craftrigs.*): an army
# prepared before it is prepared again.
HULL_RIGS_VERSION = 14
# The generation from which each mission writes its own sound record beside the
# sub-level record it shares (audio/<sub-level>/<mission>.json): the maps whose
# missions share a sub-level with another map's are prepared again, and only
# they. (Effect packs of an older generation are rebuilt by their own check,
# zero_fx2.pack_current, whatever the generation.)
OWN_SOUND_VERSION = 15
# The maps whose missions share a sound sub-level with another map's: the
# Galactic Civil War space battles share spa1gcw, the Clone Wars ones spa2cw.
STOCK_SPACE_MAPS = ("spa1", "spa3", "spa6", "spa7", "spa8", "spa9")
# The generation from which a map's collision masks follow each class's collision lists (SoldierCollision,
# VehicleCollision, ..., VehicleCollisionOnly: extract_swbf2.collision_rules): every map prepared before it is
# prepared again. Only the map step writes collision masks (the map's, its props' and its layers'), so nothing
# else is: armies, effect packs, the shared step and the sound do not read collision lists.
COLLISION_LISTS_VERSION = 16
# The generation from which a map's large cylinder primitives keep their rims within 3 cm of the authored radius
# (extract_swbf2.cylinder_segments: Mygeeto's platform beside the CIS flag): every map prepared before it is
# prepared again. Only the map step places a map's and its props' collision primitives; an army's collision is
# not refined (zero_world.place_shape keeps 16 sides unless the map step asks), so nothing else is.
CYLINDERS_VERSION = 17
# Mod roots use the same generation as the library. Only mods need new mission receipts.
MOD_MISSIONS_VERSION = 18
HUD_ART_VERSION = 19
BUFF_EFFECTS_VERSION = 20
REMASTER_VERSION = 21
# Each stock Space map gains path group metadata. A map and its mission
# effects also need the meshes and explosions requested only by script.
SCRIPTED_FIELDS_VERSION = 22
MOD_SIDES_VERSION = 23
HUD_POSE_VERSION = 24
DEBUFF_EFFECTS_VERSION = 25
# A mod's soldiers keep one weapon in each slot, borrow the saber moves another army carries and take their
# first-person arms from their own side file. The game's own armies come out the same, so none is prepared again.
MOD_SOLDIERS_VERSION = 26
# Any map can declare lightning or place an object with no loaded class.
# side_current checks tracked vehicles separately.
WEATHER_AND_PLACEMENTS_VERSION = 27
# Every generation since the first prepared files that still play (OLDEST_RULED), each with the rule
# still_done applies for it. A generation step (content-version.json "swbf2") with no rule here stops the
# preparation instead of keeping every step of an older tree and calling it the new generation.
OLDEST_RULED = 13
GENERATION_RULES = {
    MAPS_CURRENT_VERSION: "every map (skinned ground-hull rigs)",
    HULL_RIGS_VERSION: "every army (ground vehicles' rigs)",
    OWN_SOUND_VERSION: "the maps whose missions share a sound sub-level",
    COLLISION_LISTS_VERSION: "every map (collision lists)",
    CYLINDERS_VERSION: "every map (large cylinders)",
    MOD_MISSIONS_VERSION: "mod missions only (keep every stock step)",
    HUD_ART_VERSION: "shared HUD and map overrides with stale equipment art (checked by catalog)",
    REMASTER_VERSION: "maps, armies, mission effects, scenery and shared first-person and HUD data",
    SCRIPTED_FIELDS_VERSION: "stock Space maps and mission effects (path groups and asteroid fields)",
    MOD_SIDES_VERSION: "mod sides and missions, plus shared data with missing font pages (checked by catalog)",
    HUD_POSE_VERSION: "shared HUD and map overrides with unposed weapon art (checked by catalog)",
    DEBUFF_EFFECTS_VERSION: "mission effects with soldier poison (checked by zero_fx2.pack_current)",
    MOD_SOLDIERS_VERSION: "ground maps (path collisions), mod armies and first-person arms",
    WEATHER_AND_PLACEMENTS_VERSION: "every map (lightning and undefined placements), shared scope HUD, armies missing track names",
    BUFF_EFFECTS_VERSION: "mission effects with soldier buff glows (checked by zero_fx2.pack_current)",
}


def unruled_generations(prepared=None):
    """The generations from OLDEST_RULED to `prepared` (the tools' own) that name no rule in GENERATION_RULES."""
    top = PREPARED_VERSION if prepared is None else prepared
    return [generation for generation in range(OLDEST_RULED, top + 1) if generation not in GENERATION_RULES]


# A map's optional drawing-only packs, each its own step after the map, in <kind>/<map>/ with its
# marker file written last: (kind, marker, label). Never in the receipt's plan or the content
# fingerprint, so a tree prepared before a pack existed gains it quietly in the menu's background run.
# The file an army's pieces pack writes last: pickups.json, the models of the power-ups its soldiers drop, since
# the pack holds them too. A pack built before (chunks.json alone) is built again in the menu's background run, and
# only that small step: no generation step, nothing else of the library runs again.
PIECES_MARKER = "pickups.json"
OPTIONAL_MAP_PACKS = (("attached", "props.json", "Attached set pieces"), ("haze", "haze.json", "Haze"),
                      ("domes", "colors.json", "Sky colors"))
# The optional steps' key prefixes, one per optional pack's folder (zero_outputs2.OPTIONAL_PACKS): outside the
# recorded plan, and a failure only leaves the extra out (a later run tries it again).
OPTIONAL_PREFIXES = tuple(f"{folder}:" for folder in products.OPTIONAL_PACKS)
# The optional steps, the KTX2 copies of the core steps' textures among them (tools/zero_textures2.py).
OPTIONAL_KEYS = (*OPTIONAL_PREFIXES, textures.STEP)
# The order the core steps start in, as cores and memory allow (the plan the screen lists keeps its
# own): the long ones first, so none is left running alone at the end. The armies (four of them 30-70 s
# on four cores) used to come last; the shared step starts as soon as a core is free beside the maps,
# and the effect packs, short since each map's missions share their textures, fill the cores at the end.
RUN_ORDER = ("side:", "map:", "common", "effects:")


# Each recorder starts a client process. Leave room for its libraries and the mission archive.
RECORDERS = 8
RECORDER_BYTES = 256 * zero_memory.MB
# The folder of the run's session that keeps each original sound stream once for every map that opens it.
STREAM_CACHE = "source-streams"


def recorder_workers(jobs, cores=None):
    """Keep the desktop reserve even when the caller asks for more workers than fit."""
    if cores is None:
        cores = getattr(os, "process_cpu_count", os.cpu_count)() or 1
    free = zero_memory.available()
    if free is None:
        return 1
    return max(1, min(jobs, cores, RECORDERS, (free - zero_memory.reserve()) // RECORDER_BYTES))


def run_order(item):
    key = item[0]
    return next((i for i, kind in enumerate(RUN_ORDER) if key == kind or kind.endswith(":") and key.startswith(kind)),
                len(RUN_ORDER))


def still_done(done, version):
    """Keep finished steps that no later generation changed. Refuse an
    upgrade if the tools have no rule for any generation in the chain."""
    missing = unruled_generations()
    if missing and version < PREPARED_VERSION:
        raise RuntimeError(f"the 2005 tools step to generation {PREPARED_VERSION} with no rule for generation(s) "
                           f"{missing} in zero_mission2.GENERATION_RULES: which prepared steps must run again?")
    # These products share material, layer and attachment records. Retain the
    # independent audio enhancement cache, menu music, videos and aiming shapes only.
    if version < REMASTER_VERSION <= PREPARED_VERSION:
        return [key for key in done if key.startswith(("audio:", "movies:", "reticles:", "music:"))]
    prefixes = []
    again = {f"map:{map_id}" for map_id in STOCK_SPACE_MAPS} if version < OWN_SOUND_VERSION else set()
    if version < WEATHER_AND_PLACEMENTS_VERSION <= PREPARED_VERSION:
        prefixes.append("map:")
        again.add("common")  # The plain scope picture and its HUD presentation entry.
    if version < MAPS_CURRENT_VERSION or version < COLLISION_LISTS_VERSION or version < CYLINDERS_VERSION:
        prefixes.append("map:")
    if version < HULL_RIGS_VERSION:
        prefixes.append("side:")
    if version < SCRIPTED_FIELDS_VERSION <= PREPARED_VERSION:
        again.update(f"{step}:{m}" for m in STOCK_SPACE_MAPS for step in ("map", "effects"))
    if version < MOD_SOLDIERS_VERSION <= PREPARED_VERSION:
        # The same release adds collision along ground paths. Space maps have no such barriers.
        again.update(key for key in done if key.startswith("map:") and key[4:] not in STOCK_SPACE_MAPS)
    return [key for key in done if not key.startswith(tuple(prefixes)) and key not in again]
# The two battles proven first; they are prepared before the rest of the game's list.
OPENING_MISSIONS = {"tat2": "tat2g_eli", "spa6": "spa6c_ass"}
# The shell's mission list script and the globals it declares: Instant Action's and multiplayer's lists, and
# the tables that turn a list entry's mode and era keys into the mission script's name.
MISSION_LIST = ("missionlist", "shell.lvl")
LIST_GLOBALS = ("sp_missionselect_listbox_contents", "mp_missionselect_listbox_contents", "gMapModes", "gMapEras")


# Standard v1.3 era/mode definitions used as fallback when an add-on declares v1.3 modes
# (such as Campaign `mode_c` or Siege `mode_siege`) against a stock shell.lvl.
V13_FALLBACK_MODES = (
    {"key": "mode_c", "subst": "c", "showstr": "modename.name.c", "descstr": "modename.description.c"},
    {"key": "mode_obj", "subst": "obj", "showstr": "modename.name.obj", "descstr": "modename.description.obj"},
    {"key": "mode_siege", "subst": "siege", "showstr": "modename.name.siege", "descstr": "modename.description.siege"},
    {"key": "mode_seige", "subst": "seige", "showstr": "modename.name.siege", "descstr": "modename.description.siege"},
    {"key": "mode_uber", "subst": "uber", "showstr": "modename.name.uber", "descstr": "modename.description.uber"},
    {"key": "mode_bf1", "subst": "bf1", "showstr": "modename.name.bf1", "descstr": "modename.description.bf1"},
    {"key": "mode_holo", "subst": "holo", "showstr": "modename.name.holo", "descstr": "modename.description.holo"},
    {"key": "mode_ord66", "subst": "ord66", "showstr": "modename.name.ord66", "descstr": "modename.description.ord66"},
    {"key": "mode_dm", "subst": "dm", "showstr": "modename.name.dm", "descstr": "modename.description.dm"},
    {"key": "mode_tdm", "subst": "tdm", "showstr": "modename.name.tdm", "descstr": "modename.description.tdm"},
    {"key": "mode_space", "subst": "space", "showstr": "modename.name.space", "descstr": "modename.description.space"},
    {"key": "mode_c1", "subst": "c1", "showstr": "modename.name.c1", "descstr": "modename.description.c1"},
    {"key": "mode_c2", "subst": "c2", "showstr": "modename.name.c2", "descstr": "modename.description.c2"},
    {"key": "mode_c3", "subst": "c3", "showstr": "modename.name.c3", "descstr": "modename.description.c3"},
    {"key": "mode_c4", "subst": "c4", "showstr": "modename.name.c4", "descstr": "modename.description.c4"},
    {"key": "mode_hctf", "subst": "hctf", "showstr": "modename.name.hctf", "descstr": "modename.description.hctf"},
    {"key": "mode_vhcon", "subst": "vhcon", "showstr": "modename.name.vhcon", "descstr": "modename.description.vhcon"},
    {"key": "mode_vhtdm", "subst": "vhtdm", "showstr": "modename.name.vhtdm", "descstr": "modename.description.vhtdm"},
    {"key": "mode_vhctf", "subst": "vhctf", "showstr": "modename.name.vhctf", "descstr": "modename.description.vhctf"},
    {"key": "mode_avh", "subst": "avh", "showstr": "modename.name.avh", "descstr": "modename.description.avh"},
    {"key": "mode_lms", "subst": "lms", "showstr": "modename.name.lms", "descstr": "modename.description.lms"},
    {"key": "mode_vh", "subst": "vh", "showstr": "modename.name.vh", "descstr": "modename.description.vh"},
    {"key": "mode_race", "subst": "race", "showstr": "modename.name.race", "descstr": "modename.description.race"},
    {"key": "mode_koh", "subst": "koh", "showstr": "modename.name.koh", "descstr": "modename.description.koh"},
    {"key": "mode_tdf", "subst": "tdf", "showstr": "modename.name.tdf", "descstr": "modename.description.tdf"},
    {"key": "mode_surv", "subst": "surv", "showstr": "modename.name.surv", "descstr": "modename.description.surv"},
    {"key": "mode_rpg", "subst": "rpg", "showstr": "modename.name.rpg", "descstr": "modename.description.rpg"},
    {"key": "mode_wav", "subst": "wav", "showstr": "modename.name.wav", "descstr": "modename.description.wav"},
    {"key": "mode_ctrl", "subst": "ctrl", "showstr": "modename.name.ctrl", "descstr": "modename.description.ctrl"},
    {"key": "mode_jhu", "subst": "jhu", "showstr": "modename.name.jhu", "descstr": "modename.description.jhu"},
    {"key": "mode_wea", "subst": "wea", "showstr": "modename.name.wea", "descstr": "modename.description.wea"},
    {"key": "mode_ins", "subst": "ins", "showstr": "modename.name.ins", "descstr": "modename.description.ins"},
)


def era_code(letter):
    """Map a 2005 era letter (`c`, `g`, or any v1.3 single-character era code) to its canonical era id."""
    if not isinstance(letter, str) or len(letter) != 1:
        return None
    low = letter.lower()
    if not (low.isascii() and low.isalnum()):
        return None
    return profile(SWBF2).mission_eras.get(low, low)


def _normalize_lua_table(value):
    """Unwrap lossless `{"$bfe": "table", "entries": [[k, v], ...]}` dicts to string-keyed dicts."""
    if isinstance(value, dict):
        if value.get("$bfe") == "table" and isinstance(value.get("entries"), list):
            out = {}
            for pair in value["entries"]:
                if isinstance(pair, list) and len(pair) == 2 and isinstance(pair[0], str):
                    out[pair[0]] = _normalize_lua_table(pair[1])
            return out
        return {k: _normalize_lua_table(v) for k, v in value.items()}
    if isinstance(value, list):
        return [_normalize_lua_table(item) for item in value]
    return value


def _table_rows(value):
    """Rows in Lua array order, including sparse lists and lists with extra named fields."""
    if isinstance(value, dict) and value.get("$bfe") == "table" and isinstance(value.get("entries"), list):
        indexed = [pair for pair in value["entries"] if isinstance(pair, list) and len(pair) == 2
                   and (type(pair[0]) is int or isinstance(pair[0], float) and pair[0].is_integer())
                   and pair[0] >= 1]
        value = [row for _, row in sorted(indexed, key=lambda pair: pair[0])]
    if not isinstance(value, list):
        return []
    return [_normalize_lua_table(row) for row in value if isinstance(row, dict)]


def with_extended_tables(tables):
    """Return `tables` augmented with v1.3 fallback modes and eras that are absent from `tables`."""
    modes = _table_rows(tables.get("gMapModes"))
    have_mode_keys = {m.get("key") for m in modes if isinstance(m.get("key"), str)}
    for extra in V13_FALLBACK_MODES:
        if extra["key"] not in have_mode_keys:
            modes.append(dict(extra))
            have_mode_keys.add(extra["key"])
    eras = _table_rows(tables.get("gMapEras"))
    have_era_letters = {e.get("subst", "").lower() for e in eras if isinstance(e.get("subst"), str)}
    for ch in "abcdefghijklmnopqrstuvwxyz1234567890":
        if ch not in have_era_letters:
            eras.append({"key": f"era_{ch}", "subst": ch, "showstr": f"common.era.{era_code(ch)}"})
            have_era_letters.add(ch)
    return {**tables, "gMapModes": modes, "gMapEras": eras}


def read_mission_list_tables(shell_path):
    """Read `LIST_GLOBALS` from `shell.lvl`, preloading `ifs_era_handler` when the archive ships it."""
    from zero_scripts2 import script_index
    shell_path = Path(shell_path)
    preload = ()
    if shell_path.is_file():
        try:
            scripts = script_index(shell_path.read_bytes())
        except (OSError, ValueError):
            scripts = {}
        if "ifs_era_handler" in scripts:
            preload = ("ifs_era_handler",)
    script, _ = MISSION_LIST
    if not preload:
        return read_script_globals(shell_path, script, LIST_GLOBALS, preload=preload)
    # The v1.3 handler also publishes its tables as custom_* globals. A shell may
    # leave the public name empty until its menu initializes.
    names = LIST_GLOBALS + tuple(f"custom_{key}" for key in LIST_GLOBALS)
    values = read_script_globals(shell_path, script, names, preload=preload)
    return with_extended_tables({
        key: _table_rows(values.get(key)) or _table_rows(values.get(f"custom_{key}"))
        for key in LIST_GLOBALS
    })


def mission_archive(map_id=None):
    """The mission.lvl holding a map's missions: in a mod's preparation the one its world plan names
    (zero_addon.mod_worlds; a map the plan does not name is the game's, as the plan names every add-on map),
    else the mod's add-on whose folder holds the map's world or matches its id (its first add-on otherwise),
    else the game's."""
    from zero_addon import mod_add_ons, mod_worlds
    from zero_paths import child
    plan = mod_worlds()
    if map_id and plan:
        planned = plan.get(map_id.lower())
        if isinstance(planned, dict) and planned.get("mission"):
            return Path(planned["mission"])
        return resolve(GAME, "mission.lvl")
    archives = [(add_on, child(add_on.root, "mission.lvl")) for add_on in mod_add_ons()]
    archives = [(add_on, path) for add_on, path in archives if path]
    if not archives:
        return resolve(GAME, "mission.lvl")
    for add_on, path in archives:
        if map_id and (child(add_on.root, map_id[:3], f"{map_id}.lvl") or add_on.name == map_id.lower()):
            return path
    return archives[0][1]


def opening_manifest(map_id, script=None):
    return read_mission_manifest(mission_archive(map_id), script or OPENING_MISSIONS[map_id])


def list_missions(tables):
    """Both lists in menu order. Older catalogs imply single-player membership."""
    rows = _single_player_rows(tables)
    seen = {row["script"]: row for row in rows}
    online = tables.get("mp_missionselect_listbox_contents") or []
    for row in _single_player_rows({**tables, "sp_missionselect_listbox_contents": online}, "hosted"):
        if row["script"] not in seen:
            row["singleplayer"] = False
            rows.append(row)
            seen[row["script"]] = row
        elif "mapColor" in row:
            # The same mission can be listed with different colours in each menu.
            seen[row["script"]].setdefault("mapColor", {}).update(row["mapColor"])
    return rows


def _single_player_rows(tables, menu="instant"):
    """The missions a mission list offers, in its order: dicts with map, era (cw, gcw, or custom era letter),
    mode (the script's suffix), script, and whether the multiplayer list offers it too. `tables` holds LIST_GLOBALS."""
    modes = [(m["key"], m["subst"], m) for m in _table_rows(tables.get("gMapModes"))
             if isinstance(m.get("key"), str) and isinstance(m.get("subst"), str)]
    letters = [(e["subst"].lower(), e) for e in _table_rows(tables.get("gMapEras")) if era_code(e.get("subst"))]

    def text(table, key):
        return table.get(key) if isinstance(table.get(key), str) else None

    def override(changes, key, short):
        # The patch uses the full field name. Older add-ons use just the substitution.
        for name in (key, short):
            if isinstance(changes.get(name), dict):
                return changes[name]
        return {}

    online = {}
    for entry in _table_rows(tables.get("mp_missionselect_listbox_contents")):
        pattern = text(entry, "mapluafile")
        if pattern:
            online.setdefault(pattern.lower(), set()).update(key for key, flag in entry.items() if flag)
    found = []
    for entry in _table_rows(tables.get("sp_missionselect_listbox_contents")):
        pattern = text(entry, "mapluafile")
        if not pattern or pattern.count("%s") != 2 or pattern.count("%") != 2:
            continue
        map_id = pattern.split("%", 1)[0].lower()
        changes = entry.get("change") if isinstance(entry.get("change"), dict) else {}
        # v1.3 applies the list entry's channels independently to the map name.
        rgb = [int(v) if type(v) in (int, float) and 0 <= v <= 255 and int(v) == v else None
               for v in (entry.get("red"), entry.get("green"), entry.get("blue"))]
        mod_level = entry.get("isModLevel") == 1
        color = {"modLevel": mod_level, "rgb": rgb} if mod_level or any(v is not None for v in rgb) else None
        for letter, era in letters:
            if not entry.get(f"era_{letter}"):
                continue
            era_override = override(changes, f"era_{letter}", letter)
            era_label = text(era_override, "name")
            for key, subst, mode in modes:
                if entry.get(f"{key}_{letter}"):
                    mode_override = override(changes, key, subst)
                    mode_label = text(mode_override, "name")
                    mode_desc = text(mode_override, "about") or text(mode_override, "desc") or text(mode, "descstr")
                    found.append({"map": map_id, "era": era_code(letter), "mode": subst,
                                  "script": (pattern % (letter, subst)).lower(),
                                  "online": f"{key}_{letter}" in online.get(pattern.lower(), ()),
                                  "modeName": mode_label or text(mode, "showstr"), "modeDescription": mode_desc,
                                  "eraName": era_label or text(era, "showstr"),
                                  **({"mapColor": {menu: color}} if color else {}),
                                  **({"eraLabel": era_label} if era_label else {}),
                                  **({"modeLabel": mode_label} if mode_label else {})})
    return found


def listed_missions(game=None, *, tables=None):
    """Every mission the game's own lists offer whose script mission.lvl holds: list_missions
    rows, read by running the shell's mission list with the recording host."""
    from zero_scripts2 import script_index
    game = GAME if game is None else Path(game)
    _, archive = MISSION_LIST
    if tables is None:
        tables = read_mission_list_tables(resolve(game, archive))
    present = script_index(resolve(game, "mission.lvl").read_bytes())
    return [row for row in list_missions(tables) if row["script"] in present]


def write_menu_missions(root, listed, prepared):
    """List the missions from the owned game in their original order, including unfinished maps."""
    held = set(Path(__file__).with_name("swbf2-held-missions.txt").read_text(encoding="utf-8").splitlines())
    rows = []
    for row in listed:
        mission_id = f"swbf2/{row['map']}:{row['era']}:{row['mode']}"
        ready = bool(prepared(row["map"]))
        rows.append({"id": mission_id, **{k: row[k] for k in ("map", "era", "mode", "script", "online", "singleplayer") if k in row},
                     "prepared": ready, "plays": ready and mission_id not in held})
    data = json.dumps({"version": 2, "missions": rows}, indent=1).encode("utf-8")
    path = Path(root) / "missions.json"
    if not path.is_file() or path.read_bytes() != data:
        with tempfile.NamedTemporaryFile(dir=root, delete=False) as temp:
            temp.write(data)
        replace(temp.name, path)


def normalized_in_place(root, actual, prior):
    """Unify any legacy generation-14 gameplay JSONs (pre-393 soldier weapon channels and the four lowercased ODF
    spellings) in place via atomic rename, so untouched maps and sides converge to generation 15 without being
    extracted again. Returns the inventory and the recorded rows as they are after it: a file it rewrote has a
    new size, which its step, kept, records (with the size from before, the next start finds the file changed
    and prepares the library again). A row is carried over only where the record matched the file before."""
    import zero_normalize2
    rewritten = set(zero_normalize2.normalize_swbf2_tree(root)["changed"])
    if not rewritten:
        return actual, prior
    before = {row[0]: row[1] for rows in actual.values() for row in rows}
    actual = products.inventory(root)
    after = {row[0]: row[1] for rows in actual.values() for row in rows}

    def carried(row):
        if (isinstance(row, list) and len(row) == 2 and row[0] in rewritten and row[0] in after
                and before.get(row[0]) == row[1]):
            return [row[0], after[row[0]]]
        return row
    return actual, {key: [carried(row) for row in rows] if isinstance(rows, list) else rows
                    for key, rows in prior.items()}


def prepared_missions(listed=None):
    """Mission scripts to prepare, by map: the opening battles' maps first, then the list's order."""
    by_map = {map_id: [script] for map_id, script in OPENING_MISSIONS.items()}
    for row in listed_missions() if listed is None else listed:
        scripts = by_map.setdefault(row["map"], [])
        if row["script"] not in scripts:
            scripts.append(row["script"])
    return by_map


def layer_name_parts(mission_archive):
    """Read identifier constants used to name worlds and roles in installed PC scripts."""
    from zero_lua import mission_scripts
    from zero_scripts2 import identifier_constants
    identifiers = set()
    if mission_archive.is_file():
        for body in mission_scripts(mission_archive.read_bytes()).values():
            identifiers.update(identifier_constants(body))
    suffixes = {m[1] for name in identifiers if (m := re.fullmatch(r"[a-z]+[0-9]+_([a-z0-9]+)", name))}
    roles = {name.split("_")[1] for name in identifiers if name.count("_") >= 2}
    return suffixes, roles & identifiers


def data_files(manifest):
    """Ordered (archive path, named subarchives) requests."""
    from zero_addon import normalize_addon_path
    for call in (manifest or {}).get("calls", []):
        if call.get("name", call.get("function")) != "ReadDataFile":
            continue
        args = call["args"]
        path, _, suffix = args[0].replace("\\", "/").lower().partition(";")
        # An add-on's mission names its own files "dc:..." or "../../addon/<id>/data/_lvl_pc/..."
        # (zero_addon.normalize_addon_path): the same places in its folder.
        norm, _ = normalize_addon_path(path)
        path = norm[3:] if norm.startswith("dc:") else norm
        names = ([suffix] if suffix else []) + [s.lower() for s in args[1:] if isinstance(s, str)]
        yield path, names


# The folders of a game's tree that hold no world: a ReadDataFile of "<folder>\\<file>.lvl" outside them
# reads a world (or, for spa_sky.lvl, the sky of a space battle).
NOT_WORLD_FOLDERS = frozenset({"side", "sound", "load", "fpm", "movies", "shell", "common"})
SKY_ARCHIVE = "spa_sky.lvl"


def read_spelling(raw, own=None):
    """A ReadDataFile path as one spelling for comparing: lower case, forward slashes, the ";sublevel"
    dropped, "dc:" (the mission's own add-on) kept. "../../addon/<id>/data/_lvl_pc/<file>" is the same file
    as "dc:<file>" (zero_addon.normalize_addon_path) when <id> is the mission's own add-on (`own`; taken to
    be when not known) and "addon:<id>/<file>" (that add-on's) otherwise."""
    from zero_addon import normalize_addon_path
    path, add_on = normalize_addon_path(raw.replace("\\", "/").lower().split(";", 1)[0])
    if add_on is not None and own is not None and add_on != str(own).lower():
        path = f"addon:{add_on}/{path[3:]}"
    prefix = next((p for p in ("dc:", "addon:") if path.startswith(p)), "")
    return prefix + "/".join(part for part in path[len(prefix):].split("/") if part)


def plain_spelling(spelling):
    """A read spelling's file within the data folder that holds it: "dc:" and "addon:<id>/" left out."""
    if spelling.startswith("dc:"):
        return spelling[3:]
    if spelling.startswith("addon:"):
        return spelling[6:].partition("/")[2]
    return spelling


def world_reads(manifest, own=None):
    """The world archives a mission reads, in its order: [(spelling, layer names)] for each ReadDataFile of
    "<folder>\\<world>.lvl" outside NOT_WORLD_FOLDERS and the space sky (read_spelling, `own` the mission's
    add-on; names lower case). A world read twice keeps its first place and gathers the names of both reads."""
    found = {}
    for call in (manifest or {}).get("calls", []):
        if call.get("name", call.get("function")) != "ReadDataFile":
            continue
        args = call.get("args") or []
        if not args or not isinstance(args[0], str):
            continue
        spelling = read_spelling(args[0], own)
        parts = plain_spelling(spelling).split("/")
        # Some packs put a level's world, sound and loading screen in
        # sibling directories. Their Core files supply shared resources.
        if len(parts) == 4 and parts[0] == "levels" and parts[2] == "world":
            if not parts[3].endswith(".lvl"):
                continue
        elif (len(parts) != 2 or parts[0] in NOT_WORLD_FOLDERS or not parts[1].endswith(".lvl")
              or parts[1] == SKY_ARCHIVE or (parts[0] == "core" and parts[1] in
                  {"ingame.lvl", "common.lvl", "fpanimset.lvl", "mapmask.lvl"})):
            continue
        names = found.setdefault(spelling, [])
        suffix = args[0].partition(";")[2].lower()
        if suffix and suffix not in names:
            names.append(suffix)
        names.extend(n for n in (s.lower() for s in args[1:] if isinstance(s, str)) if n not in names)
    return list(found.items())


def sky_read(manifest, own=None):
    """The space sky a mission reads: (spelling, sub-archive name) of its ReadDataFile of spa_sky.lvl, or None."""
    for call in (manifest or {}).get("calls", []):
        args = (call.get("args") or []) if call.get("name", call.get("function")) == "ReadDataFile" else []
        if args and isinstance(args[0], str):
            spelling = read_spelling(args[0], own)
            if spelling.rsplit("/", 1)[-1] == SKY_ARCHIVE:
                names = [s.lower() for s in args[1:] if isinstance(s, str)]
                return spelling, args[0].partition(";")[2].lower() or (names[0] if names else None)
    return None


def own_world(map_id):
    """The world a map's missions are fought in, as data_files spells it ("spa/spa8.lvl"): a mod's plan's
    first world (zero_addon.mod_worlds), else the game's convention, <planet>/<map>.lvl."""
    from zero_addon import mod_world
    planned = mod_world(map_id)
    if planned:
        return plain_spelling(planned["worlds"][0]["read"])
    return f"{map_id[:3]}/{map_id}.lvl"


def mission_assets(manifest, map_id):
    layers, sides, sounds = [], {}, []
    sky = None
    world = PurePosixPath(own_world(map_id))
    for path, names in data_files(manifest):
        archive = PurePosixPath(path)
        parent = archive.parent.name
        if archive.name == SKY_ARCHIVE and names:
            sky = names[0]
        elif archive.name == world.name and parent == world.parent.name:
            layers.extend(names)
        elif parent == "side":
            # An empty list asks for the whole archive. A second read of
            # one package must not narrow it, in either order.
            if not names or archive.stem not in sides:
                sides[archive.stem] = names
            elif sides[archive.stem]:
                sides[archive.stem].extend(names)
        elif parent == "sound":
            sounds.extend(names)
    # Two worlds can have the same relative path in different source archives.
    from zero_addon import mod_world
    planned = mod_world(map_id)
    if planned and len(planned["worlds"]) > 1:
        layers = dict(world_reads(manifest, planned.get("addOn"))).get(planned["worlds"][0]["read"], [])
    return {"layers": layers, "sides": sides, "sky": sky, "sound": sounds}


def merged_assets(manifests, map_id):
    """mission_assets of several missions of one map: layers and sound banks in first-seen order, each side's
    units united, the sky the earliest mission names. One mission's are its own, unchanged."""
    if len(manifests) <= 1:
        return mission_assets(manifests[0] if manifests else None, map_id)
    merged = {"layers": [], "sides": {}, "sky": None, "sound": []}
    for manifest in manifests:
        assets = mission_assets(manifest, map_id)
        for key in ("layers", "sound"):
            merged[key].extend(name for name in assets[key] if name not in merged[key])
        for side, names in assets["sides"].items():
            if not names or side not in merged["sides"]:
                merged["sides"][side] = list(dict.fromkeys(names))
            elif units := merged["sides"][side]:
                units.extend(name for name in names if name not in units)
        merged["sky"] = merged["sky"] or assets["sky"]
    return merged


def interface_current(root):
    """Keep complete HUDs. Retry older incomplete font exports once with the new reader."""
    from zero_battle_ui2 import EQUIPMENT_ART, LANGUAGE_TABLES
    from zero_font import incomplete_hud_fonts
    try:
        catalog = json.loads((root / "common/hud/presentation.json").read_bytes())
        common = json.loads((root / "common/common.json").read_bytes())
        # A source with no usable fonts at all uses the client's built-in
        # lettering. Don't extract the same source on every maintenance run.
        if common.get("fontCatalogVersion") != 1 and incomplete_hud_fonts(common["fonts"], common["textures"]):
            return False
    except (OSError, ValueError, TypeError, AttributeError, KeyError):
        return False
    return (isinstance(catalog, dict) and catalog.get("languageTables") == LANGUAGE_TABLES
            and catalog.get("equipmentArt") == EQUIPMENT_ART)


def side_current(directory, version):
    """Whether an army prepared at `version` needs no second run. Missing track names count only on a
    step to another generation: a library already complete at this one plays as it is, with its tracks
    still, and no background run in the menu may take that away."""
    from zero_normalize2 import side_products_current
    return side_products_current(directory) and (version == PREPARED_VERSION or not tracks_unnamed(directory))


def tracks_unnamed(directory):
    """Whether an army prepared before track materials kept their names has vehicles that move one."""
    from zero_hash import fnv1a
    try:
        units = json.loads((directory / "units.json").read_bytes())["units"]
        moves = any(key.lower() in ("wheeltexture", f"{fnv1a('WheelTexture'):08x}")
                    for unit in units.values() for key, _ in unit.get("properties") or ())
        return moves and not any(part.get("materialName") for model in
                                 json.loads((directory / "craftrigs.json").read_bytes())["models"].values()
                                 for part in model["parts"])
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return False


def map_products_current(directory):
    from zero_class_art2 import catalog_current
    from zero_vehicle2 import pack_current
    try:
        record = json.loads((directory / "map.json").read_bytes())
        return (all(isinstance(section.get(key), list) for section in [record, *record["layers"].values()]
                    for key in ("barriers", "hints")) and pack_current(directory, record)
                and catalog_current(directory / "hud"))
    except (OSError, ValueError, KeyError, TypeError, AttributeError):
        return False


def write_interface(lvl_pc, out):
    """The loading screen (`common/shell`) and the battle interface (`common/hud`) under a family root."""
    from prepare import Ran
    from zero_hud2 import write_hud_files
    from zero_load2 import write_loading_screen
    try:
        write_loading_screen(lvl_pc, out)
        write_hud_files(lvl_pc, out)
    except (OSError, ValueError) as error:
        return Ran(False, [f"The loading screen or the battle interface: {error}"])
    return Ran(True, [])


# What the shared step reads besides the armies: the interface archives and every loading backdrop.
SHARED_ARCHIVES = ("core.lvl", "common.lvl", "ingame.lvl")


def step_sizes(game, manifests_by_map):
    """Bytes of the game's files each step reads, by step key, for the client's estimate of the time left: a
    map and its effects read the map's world archives, an army its side archive, the shared step the
    interface archives and the loading backdrops, a sound step its share of the sound archive that holds its
    bank (the archive's size over the banks the missions read from it). An absent file counts 0."""
    from zero_paths import child

    def size(*parts):
        found = child(game, *parts)
        try:
            return found.stat().st_size if found and found.is_file() else 0
        except OSError:
            return 0

    sizes, bank_archives = {}, {}
    for map_id, manifests in manifests_by_map.items():
        worlds = set()
        for manifest in manifests:
            for path, names in data_files(manifest):
                archive = PurePosixPath(path)
                if archive.stem == map_id and archive.parent.name == map_id[:3]:
                    worlds.add(archive)
                elif archive.parent.name == "side":
                    sizes[f"side:{products.component(archive.stem)}"] = size(*archive.parts)
                elif archive.parent.name == "sound":
                    for name in names:
                        bank_archives[products.component(name)] = archive
        world_bytes = sum(size(*archive.parts) for archive in worlds)
        sizes[f"map:{map_id}"] = sizes[f"effects:{map_id}"] = world_bytes
    loads = child(game, "load")
    backdrops = sorted(loads.glob("*.lvl")) if loads and loads.is_dir() else []
    sizes["common"] = sum(size(name) for name in SHARED_ARCHIVES) + sum(size("load", path.name) for path in backdrops)
    sharing = {}
    for archive in bank_archives.values():
        sharing[archive] = sharing.get(archive, 0) + 1
    for bank, archive in bank_archives.items():
        sizes[f"audio:{bank}"] = size(*archive.parts) // sharing[archive]
    return sizes


class Staged:
    """A step's result and the working folder its products wait in until they are installed."""

    def __init__(self, result, work):
        self.result, self.work = result, work

    def __bool__(self):
        return bool(self.result)


def rows_by_path(rows):
    """A receipt's list of files by path; anything that is not a row left out."""
    if not isinstance(rows, list):
        return {}
    return {row[0]: row for row in rows if isinstance(row, list) and row and isinstance(row[0], str)}


def pieces_listed(root, side, recorded):
    """A side's pieces are in place: the receipt's shared rows list its pieces/<side>/ files with
    PIECES_MARKER, and each is on disk at its listed size. Anything else (damaged, cut short, never
    listed, or built before the pack held the dropped power-ups' models) builds them again."""
    return optional_listed(root, f"pieces/{side}/", PIECES_MARKER, recorded)


def attached_listed(root, map_id, recorded):
    """A map's optional drawing-only attached props are in place: the receipt's shared rows list
    its attached/<map>/ files with props.json, and each is on disk at its listed size."""
    return optional_listed(root, f"attached/{map_id}/", "props.json", recorded)


def optional_listed(root, prefix, marker, recorded):
    rows = [row for rel, row in rows_by_path(recorded).items() if rel.startswith(prefix)]
    if not any(row[0] == prefix + marker for row in rows):
        return False
    for row in rows:
        try:
            if len(row) < 2 or (root / row[0]).stat().st_size != row[1]:
                return False
        except OSError:
            return False
    return True


def read_record(path):
    """A JSON object from a prepared file, or an empty one when it is missing or damaged."""
    try:
        record = json.loads(path.read_bytes())
    except (OSError, ValueError, UnicodeError):
        return {}
    return record if isinstance(record, dict) else {}


def music_cached(root, recorded, game):
    """A copy without the shell archive may have produced an empty menu manifest.
    A later repair with the archive available must still write the tracks."""
    if not optional_listed(root, "music/", "music.json", recorded):
        return False
    tracks = read_record(root / "music/music.json").get("music")
    if tracks == []:
        # A copy genuinely without the archive is already prepared. As soon
        # as the source is restored the next verification can fill the gap.
        return not profile(SWBF2).archives(game)["sound"].is_file()
    files = rows_by_path(recorded)
    return isinstance(tracks, list) and any(
        isinstance(t, dict) and isinstance(t.get("file"), str) and t["file"].startswith("/music/")
        and t["file"][1:] in files and files[t["file"][1:]][1] > 0 for t in tracks)


def menu_first(extras):
    """The optional steps with the menu's own music and movies first: a library of this game alone
    has opened its menu by now, and it stays silent until they are there."""
    return sorted(extras, key=lambda item: not item[0].startswith(("music:", "movies:")))


def prepare_opening(args, *, initializing=False):
    """Prepare every listed mission together so an army shared by several has every roster."""
    from prepare import (Ran, SoundStage, audio_jobs, cause, clear_stream_sessions, deferring_extras, emit, ffmpeg_ok,
                         has_modules, plainly, run_steps, run_tool, sound_step_cores, step, stream_session, why)
    from zero_fx2 import add_step as add_effect_step, pack_current as effects_current
    from zero_paths import PUBLIC, plain
    from zero_scripts2 import script_chain, script_index
    from zero_sound_health import clean_temporaries
    try:
        origin = products.destination_origin(PUBLIC, initializing=initializing)
    except (OSError, ValueError) as error:
        emit("error", message=str(error))
        return 1
    leftovers = []
    actual = products.inventory(PUBLIC, leftovers=leftovers)
    receipt = PUBLIC / ".prepare-swbf2.json"
    # The menu's background run of the optional work (BFE_KEEP_COMPLETE=1) on a complete receipt:
    # the game plays from this tree meanwhile, so the receipt stays complete while only the
    # optional steps run (decided below, once the core steps are known to be cached).
    try:
        saved_receipt = json.loads(receipt.read_bytes())
    except (OSError, ValueError):
        saved_receipt = {}
    keep_wanted = (os.environ.get("BFE_KEEP_COMPLETE") == "1" and isinstance(saved_receipt, dict)
                   and saved_receipt.get("complete") is True and isinstance(saved_receipt.get("plan"), list))
    state = products.Receipt(receipt, GAME)
    rebuilding_old = origin == "early"
    if rebuilding_old and not receipt.exists():
        # Keep any inventory the early 2005 record has before retiring its old name.
        early = products.Receipt(PUBLIC / ".prepare.json", GAME)
        for field in ("outputs", "previousOutputs"):
            state.data[field] = early.data[field]
    if origin in ("early", "empty"):
        state.save(swbf2Version=PREPARED_VERSION, complete=False)
    if rebuilding_old:
        unlink(PUBLIC / ".prepare.json")
    for path in leftovers:
        if path.is_dir():
            rmdir(path)
        else:
            unlink(path)
    products.clear_workspaces(PUBLIC)
    clear_stream_sessions(PUBLIC)
    clean_temporaries(PUBLIC / "audio/enhanced")
    version = state.data.get("swbf2Version")
    if rebuilding_old or state.data.get("family") != "swbf2" or type(version) is not int or not 0 < version <= PREPARED_VERSION:
        state.data["done"] = []
    elif version != PREPARED_VERSION:
        state.data["done"] = still_done(state.data["done"], version)
    prior = state.data.get("outputs")
    if not isinstance(prior, dict):
        prior = {}
    # A failure before the plan is built still saves the receipt. Keep the last
    # inventories in it until they can be replaced or the run finishes.
    previous = state.data.get("previousOutputs")
    if isinstance(previous, dict):
        # A run that stopped wrote only the shared rows of the steps it had kept, so its "*" lacks the optional
        # packs' files: the earlier full list keeps them (each is checked on disk at its size before it counts),
        # and the newer row of a file stands over the older one.
        shared = {**rows_by_path(previous.get("*")), **rows_by_path(prior.get("*"))}
        prior = {**previous, **prior}
        if shared:
            prior["*"] = sorted(shared.values())
    # The files the inventory leaves out (the list of suns) are no part of what a step recorded either: a
    # receipt that lists them, and a library that has them unlisted, both keep their shared step.
    prior = {key: products.listed(rows) for key, rows in prior.items()}
    actual, prior = normalized_in_place(PUBLIC, actual, prior)
    loose_copies = textures.examine(PUBLIC, actual, prior)
    outputs = {}
    errors = []
    optional_failures = []  # optional steps that failed in a run keeping the receipt complete

    def cannot_start(key, error, during):
        """The run stops before any step: the receipt says why, except in the menu's background run on a
        complete receipt, which leaves the receipt as it was. The game plays from the tree meanwhile, the
        log says why, and the client tries the optional work again later (a missing mission recorder once
        turned a complete library into one that had to be prepared again)."""
        if keep_wanted:
            print(f"the optional work stopped before its steps; the prepared game is kept as it was: {error}",
                  flush=True)
        else:
            state.save(complete=False, failed=[key], failures=[{"id": key, "error": str(error)}])
        emit("error", message=plainly(error, during))
        return 1

    try:
        listed = listed_missions()
    except (ValueError, OSError, RuntimeError) as error:
        return cannot_start("missions", error, "reading the game's list of battles (shell.lvl and mission.lvl)")
    sound_stage = SoundStage(args.jobs)
    with stream_session(PUBLIC) as directory:
        sides = {}
        sounds = {}
        inputs = {}
        steps = []
        chains = {}
        effect_records = {}
        manifests_by_map = {}
        missions_of = {}
        index = None
        # Each recording is a program of its own that reads one mission: several at once, their results and the
        # first failure taken in the list's order.
        planned = prepared_missions(listed)
        recordings = {}
        recorder = ThreadPoolExecutor(recorder_workers(args.jobs))
        try:
            for map_id, scripts in planned.items():
                recordings[map_id] = [recorder.submit(opening_manifest, map_id, script) for script in scripts]
            for map_id, recorded in recordings.items():
                manifests = [recording.result() for recording in recorded]
                manifests_by_map[map_id] = manifests
                key = f"map:{map_id}"
                if index is None:
                    index = script_index(resolve(GAME, "mission.lvl").read_bytes())
                chains[key] = [(script_chain(map_id, manifest, index), manifest["script"]) for manifest in manifests]
                if state.done(key) and (not all(chain.complete(PUBLIC, mission) for chain, mission in chains[key])
                                        or not map_products_current(PUBLIC / "maps" / map_id)):
                    state.data["done"].remove(key)
                paths, encoded = [], []
                for manifest in manifests:
                    path = Path(directory) / f"{map_id}.json"
                    if len(manifests) > 1:
                        path = path.with_name(f"{map_id}-{products.component(manifest['script'].lower())}.json")
                    encoded.append(json.dumps(manifest, sort_keys=True).encode("utf-8"))
                    path.write_bytes(encoded[-1])
                    paths.append(path)
                missions = [manifest["script"] for manifest in manifests]
                effect_records[f"effects:{map_id}"] = add_effect_step(
                    steps, state, PUBLIC, map_id, missions[0] if len(missions) == 1 else missions,
                    lambda m=map_id, ps=tuple(paths): run_core("zero_fx2.py", m, *map(str, ps)),
                )
                inputs[map_id] = hashlib.sha256(b"\n".join(encoded)).hexdigest()
                missions_of[key] = []
                for manifest in manifests:
                    assets = mission_assets(manifest, map_id)
                    missions_of[key].append((manifest["script"], {products.component(b) for b in assets["sound"]}))
                    for bank in assets["sound"]:
                        if key not in sounds.setdefault(products.component(bank), []):
                            sounds[products.component(bank)].append(key)
                    for side, names in assets["sides"].items():
                        sides.setdefault(products.component(side), []).extend(names)
                flags = [v for p in paths for v in ("--manifest", p)]
                steps.append(step(key, "core", map_id, 8, True,
                                  lambda m=map_id, f=tuple(flags): run_core("extract.py", m, "--only", "map", *f)))
        except (ValueError, OSError, RuntimeError) as error:
            return cannot_start(f"map:{map_id}", error, f"reading what the battles of {map_id} need (mission.lvl)")
        finally:
            recorder.shutdown(cancel_futures=True)
        for side, names in sides.items():
            side_key = f"side:{side}"
            if state.done(side_key) and not side_current(PUBLIC / "sides" / side, version):
                state.data["done"].remove(side_key)
            args_for_side = [v for name in dict.fromkeys(names) for v in ("--unit", name)]
            steps.append(step(side_key, "core", side, 3, True,
                              lambda s=side, flags=args_for_side: run_core("extract.py", "--only", "side", "--side", s, *flags)))
        # The water of a world whose water layer has no terrain grid beside it (presentation only):
        # an optional step after the map, in water/<map>/, listed with the shared files and never in
        # the receipt's plan, so a copy prepared before it existed writes just this in the menu's
        # background run, and a build that does not know it plays the tree as it is.
        water_lock = threading.Lock()
        for map_key in chains:
            def build_water(key=map_key, m=map_key[4:]):
                if not state.done(key):
                    return Ran(False, [f"The {m} map is not prepared."])
                work = products.new_workspace(PUBLIC)
                try:
                    result = run_tool("extract.py", m, "--only", "water", env=dict(os.environ, BFE_CONTENT_DIR=str(work)))
                    if not result:
                        return result
                    prefix = f"water/{m}/"
                    rows = [row for row in products.inventory(work, verify_links=False).get("*", [])
                            if row[0].startswith(prefix)]
                    marker = prefix + "water.json"
                    if not any(row[0] == marker for row in rows):
                        return Ran(False, [f"No {marker} was written."])
                    with water_lock:
                        # The record last, then the receipt: a stopped run leaves at worst unlisted files.
                        wanted = {row[0] for row in rows}
                        installed = products.publish_shared(PUBLIC, work, sorted(rows, key=lambda r: r[0] == marker))
                        for rel in [rel for rel in shared_out if rel.startswith(prefix) and rel not in wanted]:
                            shared_out.pop(rel)
                        for old in sorted((PUBLIC / "water" / m).rglob("*"), reverse=True):
                            if old.is_dir():
                                if not any(old.iterdir()):
                                    rmdir(old)
                            elif old.relative_to(PUBLIC).as_posix() not in wanted:
                                unlink(old)
                        shared_out.update((row[0], row) for row in installed)
                        record_shared()
                    return result
                except (OSError, ValueError) as error:
                    return Ran(False, [str(error)])
                finally:
                    rmtree(work, ignore_errors=True)
            steps.append(step(f"water:{map_key[4:]}", "extra", f"{map_key[4:]} water", 1, True, build_water))
        # The pieces each side's droids, droidekas and hulls come apart in (presentation only): an
        # optional step after the side, in pieces/<side>/, listed with the shared files and never in
        # the receipt's plan, so a copy prepared before it existed builds just these in the menu's
        # background run, and a build that does not know them plays the tree as it is. One lock with
        # the water: both publish into the same shared files and receipt.
        pieces_lock = water_lock
        for side in sides:
            def build_pieces(s=side):
                if not state.done(f"side:{s}"):
                    return Ran(False, [f"The {s} side is not prepared."])
                work = products.new_workspace(PUBLIC)
                try:
                    (work / "sides" / s).mkdir(parents=True)
                    shutil.copyfile(PUBLIC / "sides" / s / "units.json", work / "sides" / s / "units.json")
                    # The class tables name the models of the power-ups the side's soldiers drop.
                    if (PUBLIC / "sides" / s / "classes.json").is_file():
                        shutil.copyfile(PUBLIC / "sides" / s / "classes.json", work / "sides" / s / "classes.json")
                    result = run_tool("extract.py", "--only", "pieces", "--side", s,
                                      env=dict(os.environ, BFE_CONTENT_DIR=str(work)))
                    if not result:
                        return result
                    prefix = f"pieces/{s}/"
                    rows = [row for row in products.inventory(work, verify_links=False).get("*", [])
                            if row[0].startswith(prefix)]
                    marker = prefix + PIECES_MARKER
                    if not any(row[0] == marker for row in rows):
                        return Ran(False, [f"No {marker} was written."])
                    with pieces_lock:
                        # The records last (the models', then the marker), then the receipt: a stopped run
                        # leaves at worst unlisted pieces.
                        wanted = {row[0] for row in rows}
                        installed = products.publish_shared(
                            PUBLIC, work, sorted(rows, key=lambda r: (r[0] == marker, r[0] == prefix + "chunks.json")))
                        for rel in [rel for rel in shared_out if rel.startswith(prefix) and rel not in wanted]:
                            shared_out.pop(rel)
                        # Files an earlier build of the pieces left that this one did not write.
                        for old in sorted((PUBLIC / "pieces" / s).rglob("*"), reverse=True):
                            if old.is_dir():
                                if not any(old.iterdir()):
                                    rmdir(old)
                            elif old.relative_to(PUBLIC).as_posix() not in wanted:
                                unlink(old)
                        shared_out.update((row[0], row) for row in installed)
                        record_shared()
                    return result
                except (OSError, ValueError) as error:
                    return Ran(False, [str(error)])
                finally:
                    rmtree(work, ignore_errors=True)
            # Each reads its side and the shared archives into memory: at most two at once.
            steps.append(step(f"pieces:{side}", "extra", f"Wreck pieces of army {side}", 1, True, build_pieces,
                              group=("pieces", lambda: 2)))
        # The pulse values of each map's energy materials (presentation only), as the pieces: an
        # optional step after the map, in energy/<map>.json, listed with the shared files and never
        # in the receipt's plan; until it has run the game draws those materials without a pulse.
        for map_id in manifests_by_map:
            def build_energy(m=map_id):
                work = products.new_workspace(PUBLIC)
                try:
                    result = run_tool("extract.py", m, "--only", "energy", env=dict(os.environ, BFE_CONTENT_DIR=str(work)))
                    if not result:
                        return result
                    marker = f"energy/{m}.json"
                    rows = [row for row in products.inventory(work, verify_links=False).get("*", []) if row[0] == marker]
                    if not rows:
                        return Ran(False, [f"No {marker} was written."])
                    with pieces_lock:
                        installed = products.publish_shared(PUBLIC, work, rows)
                        shared_out.update((row[0], row) for row in installed)
                        record_shared()
                    return result
                except (OSError, ValueError) as error:
                    return Ran(False, [str(error)])
                finally:
                    # The retrying removal (zero_retry), as the other steps' scratch folders: on Windows a scan or
                    # Explorer may hold a file there for a moment.
                    rmtree(work, ignore_errors=True)
            steps.append(step(f"energy:{map_id}", "extra", f"Energy materials of {map_id}", 1, True, build_energy))
        # Drawing-only props attached to placed objects (Jabba on his bed, the rancor in its pit):
        # an optional step after the map, in attached/<map>/, listed with the shared files and never
        # in the receipt's plan or the content fingerprint, so existing libraries gain them quietly
        # in the menu's background run without changing generation 15 map files.
        # The map's haze (the FogCloud band and the placed dust, mist and cloud objects) is the same
        # kind of step, in haze/<map>/ with haze.json last, and so are its sky models' colours, in domes/<map>/.
        attached_lock = water_lock
        for map_key in chains:
            for kind, marker_name, label in OPTIONAL_MAP_PACKS:
                def build_pack(key=map_key, m=map_key[4:], kind=kind, marker_name=marker_name):
                    if not state.done(key):
                        return Ran(False, [f"The {m} map is not prepared."])
                    work = products.new_workspace(PUBLIC)
                    try:
                        map_json = PUBLIC / "maps" / m / "map.json"
                        if map_json.is_file():
                            (work / "maps" / m).mkdir(parents=True, exist_ok=True)
                            shutil.copyfile(map_json, work / "maps" / m / "map.json")
                        result = run_tool("extract.py", m, "--only", kind,
                                          env=dict(os.environ, BFE_CONTENT_DIR=str(work)))
                        if not result:
                            return result
                        prefix = f"{kind}/{m}/"
                        rows = [row for row in products.inventory(work, verify_links=False).get("*", [])
                                if row[0].startswith(prefix)]
                        marker = prefix + marker_name
                        if not any(row[0] == marker for row in rows):
                            return Ran(False, [f"No {marker} was written."])
                        with attached_lock:
                            wanted = {row[0] for row in rows}
                            installed = products.publish_shared(PUBLIC, work, sorted(rows, key=lambda r: r[0] == marker))
                            for rel in [rel for rel in shared_out if rel.startswith(prefix) and rel not in wanted]:
                                shared_out.pop(rel)
                            for old in sorted((PUBLIC / kind / m).rglob("*"), reverse=True):
                                if old.is_dir():
                                    if not any(old.iterdir()):
                                        rmdir(old)
                                elif old.relative_to(PUBLIC).as_posix() not in wanted:
                                    unlink(old)
                            shared_out.update((row[0], row) for row in installed)
                            record_shared()
                        return result
                    except (OSError, ValueError) as error:
                        return Ran(False, [str(error)])
                    finally:
                        rmtree(work, ignore_errors=True)
                steps.append(step(f"{kind}:{map_key[4:]}", "extra", f"{label} of {map_key[4:]}", 1, True,
                                  build_pack, group=(kind, lambda: 2)))
        # Where the menu's backdrop movies are in the copy's movie archive (presentation only): an
        # optional step, in movies/, listed with the shared files and never in the receipt's plan, so
        # a library prepared before it existed gains it quietly in the menu's background run.
        def build_movies():
            import zero_movies2
            work = products.new_workspace(PUBLIC)
            try:
                zero_movies2.write(GAME, work)
                prefix = zero_movies2.FOLDER + "/"
                rows = [row for row in products.inventory(work, verify_links=False).get("*", [])
                        if row[0].startswith(prefix)]
                if not any(row[0] == zero_movies2.MANIFEST for row in rows):
                    return Ran(False, [f"No {zero_movies2.MANIFEST} was written."])
                with water_lock:
                    wanted = {row[0] for row in rows}
                    installed = products.publish_shared(PUBLIC, work, rows)
                    for rel in [rel for rel in shared_out if rel.startswith(prefix) and rel not in wanted]:
                        shared_out.pop(rel)
                    shared_out.update((row[0], row) for row in installed)
                    record_shared()
                return Ran(True, [])
            except (OSError, ValueError, KeyError) as error:
                return Ran(False, [str(error)])
            finally:
                rmtree(work, ignore_errors=True)
        steps.append(step("movies:shell", "extra", "Menu movies", 1, True, build_movies))
        # The aiming reticle's models as outlines (the Enhanced reticle, drawn sharp at the screen's size):
        # an optional step like the movies' list, in reticles/, so a library prepared before it existed
        # gains it quietly in the menu's background run and is never sent to preparation for it.
        def build_reticles():
            import zero_reticles2
            work = products.new_workspace(PUBLIC)
            try:
                zero_reticles2.write(GAME, work)
                prefix = zero_reticles2.FOLDER + "/"
                rows = [row for row in products.inventory(work, verify_links=False).get("*", [])
                        if row[0].startswith(prefix)]
                if not any(row[0] == zero_reticles2.MANIFEST for row in rows):
                    return Ran(False, [f"No {zero_reticles2.MANIFEST} was written."])
                with water_lock:
                    wanted = {row[0] for row in rows}
                    installed = products.publish_shared(PUBLIC, work, rows)
                    for rel in [rel for rel in shared_out if rel.startswith(prefix) and rel not in wanted]:
                        shared_out.pop(rel)
                    shared_out.update((row[0], row) for row in installed)
                    record_shared()
                return Ran(True, [])
            except (OSError, ValueError, KeyError) as error:
                return Ran(False, [str(error)])
            finally:
                rmtree(work, ignore_errors=True)
        steps.append(step("reticles:hud", "extra", "Aiming reticle shapes", 1, True, build_reticles))
        # The menu's music, for a library of the 2005 game alone: an optional step like the movies' list, in music/.
        def build_music():
            import zero_music2
            work = products.new_workspace(PUBLIC)
            try:
                zero_music2.write(GAME, work)
                prefix = zero_music2.FOLDER + "/"
                rows = [row for row in products.inventory(work, verify_links=False).get("*", [])
                        if row[0].startswith(prefix)]
                if not any(row[0] == zero_music2.MANIFEST for row in rows):
                    return Ran(False, [f"No {zero_music2.MANIFEST} was written."])
                with water_lock:
                    wanted = {row[0] for row in rows}
                    installed = products.publish_shared(PUBLIC, work, rows)
                    for rel in [rel for rel in shared_out if rel.startswith(prefix) and rel not in wanted]:
                        shared_out.pop(rel)
                    shared_out.update((row[0], row) for row in installed)
                    record_shared()
                return Ran(True, [])
            except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
                return Ran(False, [str(error)])
            finally:
                rmtree(work, ignore_errors=True)
        steps.append(step("music:shell", "extra", "Menu music", 1, True, build_music))
        def common_and_first_person():
            work = here.work
            result = run_core("extract.py", "--only", "common")
            if not result:
                return result
            flags = []
            for side, names in sides.items():
                flags.extend(("--side", side))
                for name in dict.fromkeys(names):
                    flags.extend(("--unit", name))
            with tempfile.TemporaryDirectory(dir=work) as scratch:
                result = run_tool("zero_fp2.py", "--game", GAME, "--out", scratch, *flags,
                                  env=dict(os.environ, BFE_CONTENT_DIR=scratch))
                if result:
                    replace(Path(scratch) / "firstperson", work / "firstperson")
            # The loading screen the menus need to offer a battle, and the battle's HUD.
            return write_interface(GAME, work) if result else result

        steps.append(step("common", "core", "Shared animations, loading screens and HUD", 3, True,
                          common_and_first_person))
        available = has_modules("numpy", "scipy", "soundfile", "soxr") and ffmpeg_ok()
        for bank in sounds:
            key = f"audio:{bank}"
            if state.done(key) and not (PUBLIC / "audio" / "enhanced" / bank / "manifest.json").is_file():
                state.data["done"].remove(key)
            def enhance(b=bank):
                if any(not state.done(world) for world in sounds[b]):
                    return False
                return sound_stage.run(b, "--stream-session", directory)
            steps.append(step(key, "extra", f"Enhancing sound: {bank}", 6, available, enhance,
                              after=("map:",), cores=sound_step_cores(args.jobs), group=("sound", sound_stage.at_once)))
        # The KTX2 copies of the textures the core steps wrote, for every one of them that is done. Beside the
        # Enhanced sound the encoders have a share of the cores, which is what the step counts.
        optional_off = args.core_only or deferring_extras()
        encoders = args.jobs if args.no_enhanced_sound or not available else min(args.jobs, audio_jobs(args.jobs))
        def build_textures():
            def progress(share):
                emit("step", key=textures.STEP, label="Compressing textures", phase="extra", weight=8,
                     status="running", progress=round(share, 3))
            try:
                if textures.write(PUBLIC, outputs, encoders, water_lock, state.save, progress):
                    return Ran(True, [])
                return Ran(False, ["There is no KTX2 encoder. The game loads the PNGs."])
            except (OSError, ValueError) as error:
                return Ran(False, [str(error)])
        steps.append(step(textures.STEP, "extra", "Compressing textures", 8,
                          not optional_off and textures.available(), build_textures, cores=encoders))
        # The shared streams' treatments, decided in this order before the first sound step (one
        # battle plays its era's music once where the others loop it).
        sound_stage.battles = list(sounds)
        sound_stage.session = directory
        sizes = step_sizes(GAME, manifests_by_map)
        keys = {s[0] for s in steps}
        # A side or map no mission requests any more still belongs to its own
        # step. The client and the server both reject it in the shared list.
        removed = sorted(actual.keys() - keys - {"*"})
        if state.data.get("missionInputs") != inputs:
            state.data["done"] = []
        # The shared files (sound banks and streams, script bodies) each finished step installed, as the
        # receipt lists them, and every shared file this preparation is known to have written before.
        actual_shared = {row[0]: row for row in actual.get("*", [])}
        recorded_shared = rows_by_path(prior.get("*"))
        known_shared = {**rows_by_path(previous.get("*") if isinstance(previous, dict) else None), **recorded_shared}
        shared_files = state.data.get("sharedFiles")
        if not isinstance(shared_files, dict):
            # Older receipts have no map owners. Their maps run once to identify the files each writes.
            shared_files = {}
        installed_index = read_record(PUBLIC / products.SOUND_INDEX)
        sound_of = installed_index.get("missions") if isinstance(installed_index.get("missions"), dict) else {}

        def banks_of(key):
            return [bank for bank, users in sounds.items() if key in users]

        def shared_kept(key):
            """The shared files a finished step installed are all there as its receipt lists them, and the
            installed sound index sends each of its missions to its sound."""
            files = shared_files.get(key)
            if files is None:
                return key not in chains
            if not isinstance(files, list) or not all(isinstance(rel, str) for rel in files):
                return False
            if not all(rel in actual_shared and products.matches([recorded_shared.get(rel)], [actual_shared[rel]])
                       for rel in files):
                return False
            if not products.shared_present(PUBLIC, actual.get("*", []), banks_of(key)):
                return False
            return all(not banks or sound_of.get(script) in banks for script, banks in missions_of.get(key, ()))

        plan = [s[0] for s in steps if (not optional_off if s[0].startswith(OPTIONAL_KEYS)
                                        else s[1] != "extra" or not (args.core_only or args.no_enhanced_sound))]
        done = set(state.data["done"]) & keys
        pending, skipped = [], []
        shared_out, kept_files = {}, {}
        # What is known of each step before anything runs (kept from an earlier run, off, unavailable).
        known = {}
        for item in steps:
            key, phase, label, weight, ready = item[:5]
            rows = actual.get(key, [])
            if phase == "core":
                cached = (products.matches(products.without_copies(prior.get(key)), products.without_copies(rows))
                          and products.core_present(key, rows, effect_records.get(key))
                          and (key != "common" or (products.first_person_complete(PUBLIC, rows)
                                                   and interface_current(PUBLIC)))
                          and shared_kept(key))
            elif key.startswith("water:"):
                cached = (PUBLIC / "water" / key[6:] / "water.json").is_file()
            elif key.startswith("pieces:"):
                cached = pieces_listed(PUBLIC, key[7:], prior.get("*"))
            elif key.startswith("energy:"):
                cached = (PUBLIC / "energy" / f"{key[7:]}.json").is_file()
            elif key.startswith(tuple(f"{kind}:" for kind, _, _ in OPTIONAL_MAP_PACKS)):
                kind, map_id = key.split(":", 1)
                marker = next(m for k, m, _ in OPTIONAL_MAP_PACKS if k == kind)
                cached = optional_listed(PUBLIC, f"{kind}/{map_id}/", marker, prior.get("*"))
            elif key.startswith("movies:"):
                cached = optional_listed(PUBLIC, "movies/", "manifest.json", prior.get("*"))
            elif key.startswith("reticles:"):
                cached = optional_listed(PUBLIC, "reticles/", "shapes.json", prior.get("*"))
            elif key.startswith("music:"):
                cached = music_cached(PUBLIC, prior.get("*"), GAME)
            elif key == textures.STEP:
                # The copies on disk say it, whichever step encoded them. A core step that runs writes new PNGs.
                cached = not any(waiting[1] == "core" for waiting in pending) and textures.covered(PUBLIC, outputs)
                if cached:
                    done.add(key)
            else:
                cached = True  # Enhanced Sound has its own manifest and verification.
            if key in done and cached:
                unclaimed = loose_copies.get(key)
                outputs[key] = [row for row in rows if row[0] not in unclaimed] if unclaimed else rows
                if key in shared_files:
                    kept_files[key] = shared_files[key]
                    shared_out.update((rel, actual_shared[rel]) for rel in shared_files[key])
                known[key] = dict(status="done", cached=True)
            elif key not in plan:
                known[key] = dict(status="off")
            elif not ready:
                # Without an encoder the game loads the PNGs: nothing of the library is missing.
                if key != textures.STEP:
                    skipped.append(key)
                known[key] = dict(status="unavailable")
            else:
                pending.append(item)
        # The plan itself says which steps an earlier run left done: a run that continues or updates
        # a library never shows as if every step were still to do (a 4 minute update read "about 32
        # min left" until the kept steps were reported one by one). The step events follow as before.
        # The Enhanced sound's verification, which the run ends with, is in the plan from its start: the time
        # left counts it (it used to appear only as it began, after the last planned step).
        from prepare import planned_sound_upkeep
        upkeep = planned_sound_upkeep(args, [s for s in steps if s[0] in plan])
        emit("plan", total=sum(s[3] for s in steps) + sum(row["weight"] for row in upkeep), steps=[
            dict(key=k, phase=p, label=l, weight=w, available=a, size=sizes.get(k, 0), **known.get(k, {}))
            for k, p, l, w, a, *_ in steps] + upkeep)
        for key, phase, label, weight, *_ in steps:
            if key in known:
                emit("step", key=key, phase=phase, label=label, weight=weight, **known[key])
        if kept_files and products.SOUND_INDEX in actual_shared:
            shared_out[products.SOUND_INDEX] = actual_shared[products.SOUND_INDEX]
        map_files = products.MapFiles(directory, kept_files, previous=actual_shared.values(), recorded=known_shared)
        waiting_maps = []
        blocked_maps = set()

        def record_shared():
            outputs["*"] = sorted(shared_out.values())
            state.data["sharedFiles"] = dict(sorted(kept_files.items()))

        record_shared()
        state.data["done"] = [s[0] for s in steps if s[0] in outputs]
        # Keep the receipt complete only when nothing of the core runs again: the plan it records is
        # then what is done (the optional steps still to run are outside it, as a run without them
        # records), and each optional step that ends joins the finished ones.
        keep = keep_wanted and not removed and not any(item[1] == "core" for item in pending)
        if keep:
            plan = [key for key in plan if key in outputs]
            # What the complete receipt said beside its steps stays until this run's end says it anew.
            for field in ("extras", "missions"):
                if field in saved_receipt:
                    state.data[field] = saved_receipt[field]
            # So do the optional packs it listed, as the end lists them (each whole shared file outside the
            # sound and the scripts): a run stopped for a battle once left every pack built before unlisted,
            # to be built again by the next run.
            shared_out.update((rel, row) for rel, row in actual_shared.items()
                              if rel not in shared_out and rel.split("/", 1)[0] not in ("audio", "scripts")
                              and products.matches([recorded_shared.get(rel)], [row]))
            record_shared()
        # The optional packs stay out of the recorded plan: a build that does not know them plays the tree.
        state.data.update(swbf2Version=PREPARED_VERSION, missionInputs=inputs, outputs=outputs,
                          plan=[key for key in plan if not key.startswith(OPTIONAL_KEYS)])
        # Even with every step cached, a shared-file conflict can postpone cleanup.
        state.data["previousOutputs"] = {**{k: v for k, v in prior.items() if k not in outputs},
                                         "*": sorted(known_shared.values())}

        def finish(item, result, started, *, conflict=None):
            key, phase, label, weight = item[:4]
            if result:
                # Together: the textures step saves the receipt meanwhile, and a list of a step that is not
                # done is not of a finished library.
                with state.lock:
                    if phase == "extra":
                        outputs[key] = []
                    state.mark(key)
            elif (keep or key.startswith(OPTIONAL_KEYS)) and phase == "extra":
                # Optional: the game keeps playing the Classic sound for it (or its world without
                # the water, its units without pieces, or its energy materials without a pulse); the
                # receipt says it is missing (extras), and a later run tries it again.
                optional_failures.append({"id": key, "label": label, "error": why(result)})
            elif conflict:
                errors.extend({**row, "label": label} for row in conflict.failures(key))
                if key in chains:
                    blocked_maps.add(key)
            elif key in blocked_maps or (key.startswith("audio:") and blocked_maps.intersection(sounds[key[6:]])):
                # These steps never ran or could not publish because of a map
                # conflict. Its recovery instructions already explain the stop.
                result = Ran(False, ["Waiting for a map that could not be installed."])
            else:
                errors.append({"id": key, "label": label, "error": why(result), "cause": cause(result)})
            # A failed step says why in the log too, not only in the receipt.
            reason = {} if result else {"reason": why(result)}
            emit("step", key=key, status="done" if result else "failed", phase=phase, label=label, weight=weight,
                 **reason)

        def install(key, work):
            """Check what a step wrote in its working folder and install it: its own products, then the
            shared files it wrote. The step counts as done once the receipt lists both."""
            written = products.inventory(work, verify_links=False)
            others = sorted(set(written) - {key, "*"})
            if others:
                return Ran(False, [f"{key} wrote the products of other steps ({', '.join(others)})."])
            shared_rows = written.get("*", [])
            if key in chains:
                map_dir = work / "maps" / key[4:]
                if (map_dir / "map.json").is_file() and (
                        not (map_dir / "geom.bin").is_file() or not map_products_current(map_dir)
                        or not all(chain.complete(work, mission) for chain, mission in chains[key])):
                    return Ran(False, [f"Missing geometry, vehicle pack, navigation or script chain for {key}."])
                if not products.shared_present(work, shared_rows, banks_of(key)):
                    return Ran(False, ["The extraction produced an incomplete sound index, bank or stream."])
            record = effect_records.get(key)
            if record and not all(effects_current((work / r).parent) for r in products.records_of(record)):
                return Ran(False, [f"Incomplete effect pack for {key}."])
            own = products.publish(PUBLIC, work, key, written.get(key, []), actual.get(key, []), prior.get(key),
                                   record=record)
            products.install_unlisted(PUBLIC, work)
            installed = products.publish_shared(PUBLIC, work, shared_rows, map_key=key,
                                                writers=map_files if key in chains else None)
            outputs[key] = own
            shared_out.update((row[0], row) for row in installed)
            kept_files[key] = sorted(row[0] for row in installed if row[0] != products.SOUND_INDEX)
            record_shared()
            return Ran(True, [])

        def step_ended(item, staged, started):
            work = getattr(staged, "work", None)
            result = getattr(staged, "result", staged)
            try:
                if result:
                    result = install(item[0], work)
            except products.OutputConflict as error:
                return finish(item, Ran(False, [str(error)]), started, conflict=error)
            except (OSError, ValueError) as error:
                result = Ran(False, [str(error)])
            finally:
                if work:
                    rmtree(work, ignore_errors=True)
            if result and map_files.waits_for(item[0]):
                # A stop discards uninstalled candidates. The receipt must still ask for their maps.
                waiting_maps.append((item, started))
            else:
                finish(item, result, started)
            return result

        core = sorted((s for s in pending if s[1] == "core"), key=run_order)
        misplaced = any(rel.endswith("/" + products.COPY_LIST) for copies in loose_copies.values() for rel in copies)
        if pending or removed or misplaced:
            state.save(complete=keep)
        textures.put_aside(PUBLIC, loose_copies)
        if core:
            from zero_stream_cache import supports_links
            # A volume without links would hold the streams twice for the rest of the run.
            cache = Path(directory) / STREAM_CACHE if supports_links(directory) else None
            # Each step writes in a working folder of its own and is installed as it ends, so a stopped
            # preparation keeps every step that finished and loses only those still running.
            here = threading.local()

            def run_core(tool, *arguments):
                # The maps share one copy of each original sound stream (tools/zero_stream_cache.py), and the
                # KTX2 copies wait for the textures step.
                return run_tool(tool, *arguments, env=dict(os.environ, BFE_CONTENT_DIR=str(here.work),
                                                           BFE_TEXTURES_LATER="1",
                                                           BFE_STREAM_CACHE=str(cache) if cache else ""))

            def in_workspace(item):
                def run():
                    here.work = products.new_workspace(PUBLIC)
                    try:
                        return Staged(item[5](), here.work)
                    except Exception as error:  # noqa: BLE001 - the step fails, the others go on
                        return Staged(Ran(False, [str(error)]), here.work)
                return (*item[:5], run, *item[6:])

            run_steps([in_workspace(s) for s in core], args.jobs, step_ended, stop_when_full=True)
            if waiting_maps:
                if blocked_maps:
                    blocked_maps.update(item[0] for item, _ in waiting_maps)
                try:
                    if any(error["id"] in chains for error in errors):
                        raise ValueError("Shared files are waiting for unfinished maps.")
                    shared_out.update((row[0], row) for row in map_files.publish(PUBLIC))
                    record_shared()
                    result = Ran(True, [])
                except (OSError, ValueError) as error:
                    result = Ran(False, [str(error)])
                for item, started in waiting_maps:
                    finish(item, result, started)
        # A dropped step is known from the plan alone. Report its conflicts even
        # if an active step failed, but postpone cleanup until the core is ready.
        ready = all(state.done(s[0]) for s in steps if s[1] == "core")
        for key in removed:
            try:
                products.retire_previous(PUBLIC, key, actual[key], prior.get(key), check_only=not ready)
            except products.OutputConflict as error:
                errors.extend(error.failures(key))
            except (OSError, ValueError) as error:
                errors.append({"id": key, "error": str(error), "cause": cause(Ran(False, [str(error)]))})
        # Only the maps write shared sound and scripts. Until every map has
        # finished, an unlisted file may still be one of the required outputs.
        if all(state.done(key) for key in chains):
            try:
                needed = {rel for files in kept_files.values() for rel in files} | {products.SOUND_INDEX}
                kept, obsolete = [], []
                for row in products.inventory(PUBLIC).get("*", []) if core else actual.get("*", []):
                    rel = row[0]
                    if rel in needed or rel.split("/", 1)[0] not in ("audio", "scripts"):
                        kept.append(row)
                    else:
                        obsolete.append(row)
                if obsolete:
                    products.retire_previous(PUBLIC, "*", obsolete, list(known_shared.values()), check_only=not ready)
                if ready:
                    shared_out.clear()
                    shared_out.update((row[0], row) for row in kept)
                    record_shared()
            except products.OutputConflict as error:
                errors.extend(error.failures("*"))
            except (OSError, ValueError) as error:
                errors.append({"id": "*", "label": "Shared sound and scripts", "error": str(error),
                               "cause": cause(Ran(False, [str(error)]))})
            if ready and not errors:
                from zero_sound2 import prepare_voices
                prepare_voices(GAME, PUBLIC / "audio")
        run_steps(menu_first([s for s in pending if s[1] == "extra"]), args.jobs, finish, workers=2,
                  stop_when_full=True)
    if keep:
        # Optional steps whose tools this computer lacks leave the sound Classic, not the game unprepared.
        skipped = [key for key in skipped if not key.startswith("audio:")]
    failed = list(dict.fromkeys(e["id"] for e in errors))
    missing = sum(not state.done(f"audio:{bank}") for bank in sounds)
    state.data["done"].sort()
    if not errors and not skipped:
        state.data.pop("previousOutputs", None)
    # The game's own mission list as prepared, for the menus: every listed mission and whether its map is ready.
    state.save(complete=not (errors or skipped or args.core_only), failed=failed, failures=errors, skipped=skipped,
               extras={"enhancedSound": missing == 0, "soundSteps": missing}, addOnFailures=[],
               missions=[{**row, "prepared": state.done(f"map:{row['map']}")} for row in listed])
    for failure in optional_failures:
        print(f"optional step {failure['id']} failed, left for a later run: {failure['error']}", flush=True)
    write_menu_missions(PUBLIC, listed, lambda map_id: state.done(f"map:{map_id}"))
    if not args.core_only:
        from prepare import maintain_sound
        maintain_sound(args, locked=True, planned=upkeep)
    # SHOW DETAILS keeps the last plain lines, not the structured step events.
    blocked = dict.fromkeys(failure["file"] for failure in errors if failure.get("cause") == "conflict")
    if blocked:
        print(f"Preparation could not verify these files or folders in {plain(PUBLIC)}:", flush=True)
        for rel in blocked:
            print(f"  {rel}", flush=True)
        print("Move the listed items to a backup outside the prepared folder, then run preparation again.", flush=True)
    emit("finished", failed=failed, failures=errors, addOnFailures=[])
    return int(bool(errors))
