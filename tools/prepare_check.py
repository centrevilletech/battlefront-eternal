"""What preparation needs from an installation, looked at before anything is
converted: tools/prepare.py --check, which the desktop app runs for its
confirm screen (docs/desktop.md), and the add-on check every run starts with.

It goes through the tools' own paths (tools/zero_paths.py, zero_shell.py's
archives, zero_addon.py's maps, armies and add-ons), so it finds what a run
would trip over, in plain words: a folder or archive that is missing, empty,
not a game archive, or spelled otherwise than the tools spell it (on Linux
names must match exactly), no language folder holding the shared archive or
the front end's, a front end archive without the game's list of maps, and a
game program the maps' painted foliage can't be placed from
(tools/zero_foliage.py). It can't tell an edited archive from
the original: that would take the originals' checksums, which this project
doesn't keep.

A copy in any language passes: the tools read English where the copy has
it and the copy's own language otherwise (tools/zero_language.py), and the
report says which (language).

Add-ons are looked at one by one. One whose own files can't be read is left
out of a run altogether (zero_addon.skipped); a map of one that needs a file
neither the game nor any add-on has is left out by itself. Neither stops the
rest of the game.
"""

import os
import re
import struct
from pathlib import Path

import zero_addon
import zero_family
import zero_language
from zero_locl import localization as read_localization
from zero_lua import calls, load, mission_scripts, mission_setup
from zero_paths import GAME, install_dir, resolve

ARCHIVE = b"ucfb"  # how every game archive starts (docs/formats.md)
# Whatever reading an archive the tools can't make sense of raises: a broken
# add-on (or a damaged archive) must not stop the check, only be reported.
UNREADABLE = Exception


def install_root(game):
    """The installation folder (holding GameData, or the mounted disc /
    direct-data root when Data/_LVL_PC or _LVL_PC has no GameData wrapper)."""
    p = Path(game)
    base = install_dir(p)
    if base.name.lower() == "gamedata" and len(base.parents) >= 1:
        return base.parent
    return base


def shown(path, game):
    """A path as the player finds it, from GameData on."""
    try:
        return Path(path).relative_to(install_root(game)).as_posix()
    except ValueError:
        return Path(path).as_posix()


def spelled(path):
    """The path on disk that matches path without regard to case, or None:
    a copy whose folders lost the game's capitalization."""
    path = Path(path)
    at = Path(path.anchor)
    for part in path.parts[1:]:
        exact = at / part
        if exact.exists():
            at = exact
            continue
        try:
            at = next(entry for entry in at.iterdir() if entry.name.lower() == part.lower())
        except (OSError, StopIteration):
            return None
    return at


def problem(code, path, game, message):
    return {"code": code, "path": shown(path, game) if path is not None else None, "message": message}


def archive_problem(path, game, what=None):
    """None, or what is wrong with a game archive (or folder) a run reads:
    missing, empty, not an archive at all, or shorter than the size its header
    declares (cut off, as an unfinished download leaves it: every archive of
    both games is exactly as long as it declares). Names match without regard
    to letter case on case-sensitive file systems."""
    path = Path(path)
    actual = path if path.exists() else (spelled(path) or path)
    name = shown(actual if actual.exists() else path, game)
    about = f" ({what})" if what else ""
    try:
        if actual.is_dir():
            return None
        if actual.is_file():
            if actual.stat().st_size == 0:
                return problem("empty", actual, game, f"{name}{about} is empty.")
            with open(actual, "rb") as handle:
                head = handle.read(8)
            if head[:4] != ARCHIVE:
                return problem("damaged", actual, game, f"{name}{about} isn't a Star Wars Battlefront archive. It may be damaged.")
            if len(head) < 8 or actual.stat().st_size < 8 + struct.unpack("<I", head[4:8])[0]:
                return problem("cut", actual, game, f"{name}{about} is shorter than the game says it should be: it was cut off, "
                                                    "perhaps by a download that did not finish.")
            return None
    except OSError as error:
        return problem("unreadable", actual, game, f"{name}{about} can't be read ({error.strerror or error}).")
    return problem("missing", path, game, f"{name}{about} is missing.")


def cut_archives(game):
    """The game archives under `game` (its archive folder) that are shorter than their headers
    declare, as paths from GameData on: a run that read one would prepare what it holds and
    leave the rest out without a word (the archive readers stop at the cut). The 2005 game's movies
    are never read while preparing. Optional voice archives are checked separately."""
    found = []
    swbf2 = zero_family.is_swbf2()
    for folder, _, names in os.walk(game):
        for name in sorted(names):
            if swbf2 and name.lower().endswith(".mvs"):
                continue
            path = Path(folder) / name
            try:
                with open(path, "rb") as handle:
                    head = handle.read(8)
                if len(head) == 8 and head[:4] == ARCHIVE and path.stat().st_size < 8 + struct.unpack("<I", head[4:8])[0]:
                    from zero_voices import optional_archive
                    if not optional_archive(path.relative_to(game), swbf2):
                        found.append(shown(path, game))
            except OSError:
                continue
    return sorted(found)


def unreadable(path, game, error):
    return problem("unreadable", path, game, f"{shown(path, game)} can't be read ({str(error) or type(error).__name__}).")


def tidy(problems):
    """Each problem once (many battles read the same army), none under a
    folder already reported missing or misnamed."""
    out, seen = [], set()
    for entry in sorted((entry for entry in problems if entry), key=lambda entry: len(entry["path"] or "")):
        key = (entry["code"], entry["path"], entry["message"])
        under = entry["path"] and any(entry["path"].startswith(other["path"] + "/") for other in out
                                      if other["path"] and other["code"] in ("missing", "misnamed", "language"))
        if key not in seen and not under:
            seen.add(key)
            out.append(entry)
    return sorted(out, key=lambda entry: problems.index(entry))


def battles_of(map_id, scripts, family=None):
    """A map's mission scripts: each era's battle and its campaign version
    (bes2r, bes2a_h), as tools/extract.py reads them."""
    pattern = zero_family.profile(family).mission_pattern(map_id)
    return {name: chunk for name, chunk in scripts.items() if re.fullmatch(pattern, name.lower())}


def sound_bank(bank, root, game, family=None):
    """The sound archive a battle's first bank is in, found as
    tools/zero_sound.py's sound_file finds it."""
    sound_dir = zero_family.profile(family).sound_dir
    return zero_addon.data_file(bank, root, game) or Path(game) / sound_dir / bank.split(";", 1)[0].split("\\")[-1]


def mission_roots(game):
    """Each mission's add-on folder (where its "dc:" files are), None for
    the game's own: zero_addon.mission_root for them all at once."""
    roots = {}
    for path, root in zero_addon.mission_files(game):
        try:
            roots.update({name: root for name in mission_scripts(path.read_bytes()) if name not in roots})
        except UNREADABLE:
            continue
    return roots


def map_problems(map_id, game, scripts, roots, add_on=False, *, optional=None):
    """Check the world and mission scripts. The install check also requires
    each army and the first sound bank. The Mod Manager collects optional
    file problems separately and checks the final rosters after extraction."""
    from zero_sound import read_mission_audio

    def need(path, what, named):
        found = archive_problem(path, game, None if add_on else what)
        if found and add_on and found["code"] == "missing":
            return problem("missing", None, game, f"It needs {what}, {named}, which isn't in the add-on or the game.")
        return found

    world = zero_addon.map_archive(map_id, game)
    named_world = f"{map_id[:3].upper()}/{map_id}.lvl"
    found = []
    battles = battles_of(map_id, scripts)
    if add_on and not battles:
        found.append(problem("missing", None, game, f"Its battles ({map_id} and an era letter) aren't in its mission.lvl."))
    for mission in sorted(battles):
        try:
            setup = mission_setup(battles[mission])
            banks = read_mission_audio(calls(load(battles[mission])))["banks"]
            if optional is not None and not world.is_file() and not mission.endswith("_h"):
                requested = zero_addon.world_read(battles[mission])
                if requested:
                    named_world = requested.replace("\\", "/")
                    if named_world[:3].lower() == "dc:":
                        named_world = named_world[3:]
        except UNREADABLE as error:
            found.append(problem("unreadable", None, game, f"Its mission script {mission} can't be read ({error})."))
            continue
        # The Mod Manager checks which soldiers actually survived extraction.
        # A file read alone does not mean the mission needs it to play.
        def dependency(path, what, named):
            issue = need(path, what, named)
            if optional is None:
                found.append(issue)
            elif issue:
                reason = "missing" if issue["code"] == "missing" else "unreadable"
                optional.append(f"{map_id} ({mission}): skipped {reason} file {named}")

        for side in setup["sides"]:
            dependency(zero_addon.side_archive(side, game), "an army", f"SIDE/{side}.lvl")
        for bank in banks if optional is not None else banks[:1]:
            named = bank.split(";", 1)[0].replace("\\", "/")
            dependency(sound_bank(bank, roots.get(mission), game), "its sound", named[3:] if named[:3].lower() == "dc:" else named)
    return tidy([need(world, "its world", named_world), *found])


def language_problems(game, family=None):
    """What keeps the shared archive and the front end's from being read,
    {key: problem}: Common or Shell missing or spelled otherwise, or no
    language folder in it (ENG, FRE, whatever its name) holding its
    archive. The archive found is looked at like any other."""
    if not zero_family.profile(family).language_folders:
        return {}
    found = {}
    for key, part, name in (("common", "Common", "common.lvl"), ("shell", "Shell", "shell.lvl")):
        folder = resolve(game, part)
        if not folder.is_dir():
            found[key] = archive_problem(folder, game)
        elif zero_language.archive(folder, name) is None:
            found[key] = problem("language", folder, game, f"{shown(folder, game)} has no language folder (such as ENG or FRE) "
                                                           f"with {name} in it.")
    return found


def movie_note(path, game, prof):
    """None, or a note that the menus' movies can't be had: they are optional, so a note never stops a run
    (the menus then show the engine's own background). The 2005 game's are never read while preparing, so
    any trouble with them is a note; the 2004 game's catalog reads its archive, so only a missing one is."""
    found = archive_problem(path, game)
    if not found or (prof.id != zero_family.SWBF2 and found["code"] != "missing"):
        return None
    if found["code"] == "missing":
        found["message"] = (f"{shown(Path(path).parent, game)} has no menu movies ({Path(path).name} or a language's own, "
                            "such as shellfr.mvs). The game prepares and plays without them; the menus show a still background.")
    else:
        found["message"] += " The menus play without their movies."
    return {**found, "code": "movies"}


def notes(game=GAME, family=None):
    """What a copy lacks that preparation does without (each said once in the run's log, never a failure)."""
    from zero_shell import archives
    prof = zero_family.profile(family)
    try:
        movies = archives(game, family=prof.id)["movies"]
    except OSError:
        return []
    return [note for note in (movie_note(movies, game, prof),) if note]


def program_problem(game, family=None):
    """None, or why the game executable is missing or (for swbf1) why the
    maps' painted foliage can't be placed from Battlefront.exe."""
    from zero_foliage import placement_table
    prof = zero_family.profile(family)
    exe = prof.program_path(game)
    if not exe.is_file() or exe.stat().st_size == 0:
        found = archive_problem(exe, game) or problem("program", exe, game, f"{shown(exe, game)} is missing.")
        if prof.has_foliage_table:
            found["message"] += " The maps' grass and plants are placed from a table in it."
        return {**found, "code": "program"}
    if prof.has_foliage_table:
        try:
            placement_table(exe)
        except (ValueError, IndexError, struct.error, OSError):
            return problem("program", exe, game, f"{shown(exe, game)} isn't a version Battlefront Eternal knows (it may have been "
                                                 "modified or replaced). The maps' grass and plants are placed from a table in it.")
    return None


def stock_problems(game=GAME, family=None, recorded_assets=None):
    """What keeps the game itself from preparing: its folders, the shell's
    archives, the program, and every stock map's world, armies and sound.
    A folder that isn't there is the only problem reported."""
    from zero_shell import archives, ia_maps
    prof = zero_family.profile(family)
    game = Path(game)
    if not game.is_dir():
        matched = spelled(game)
        if matched and matched.is_dir():
            game = matched
    root = install_root(game)
    chain = []
    cur = game
    while cur != root and len(chain) < 4:
        chain.append(cur)
        cur = cur.parent
    for folder in reversed(chain):
        if not folder.is_dir():
            return [archive_problem(folder, game)]
    if not game.is_dir():
        return [archive_problem(game, game)]
    languages = language_problems(game, family=prof.id)
    arch = archives(game, family=prof.id)
    found = {key: languages.get(key) or archive_problem(path, game) for key, path in arch.items()}
    found["movies"] = None if movie_note(arch["movies"], game, prof) else found["movies"]
    shell = arch["shell"]
    if prof.lua_version == "4.0":
        try:
            scripts = mission_scripts(resolve(game, "mission.lvl").read_bytes())
        except UNREADABLE:
            scripts = {}  # reported above, as a missing or damaged archive
        try:
            maps = ia_maps(shell.read_bytes())
        except UNREADABLE:
            maps = []
            # An archive, but not the front end's whole one: the Steam copy's
            # other language folders hold one picture each (tools/zero_language.py).
            found["shell"] = found["shell"] or problem(
                "incomplete", shell, game, f"{shown(shell, game)} has no list of the game's maps, so it isn't the whole front end "
                                           "archive. Of a copy's language folders one must be complete, as ENG is in the Steam copy.")
    else:
        from zero_mission2 import OPENING_MISSIONS, data_files, listed_missions, mission_assets, prepared_missions
        from zero_scripts2 import script_chain, script_index
        try:
            scripts = script_index(arch["mission"].read_bytes())
        except UNREADABLE:
            scripts = {}
        recorder = zero_family.script_tool()
        if not recorder or not recorder.is_file():
            found["recorder"] = problem("recorder", None, game, "Set BFE_SCRIPT_TOOL to the 2005 mission recorder executable.")
        # Every mission the preparation makes: the game's own list, the opening battles first. Without the
        # recorder the list can't be read, and the opening battles' maps are what is checked.
        missions = list(OPENING_MISSIONS.items())
        if not found.get("recorder") and not found["mission"]:
            try:
                missions = [(m, s) for m, names in prepared_missions(listed_missions(game)).items() for s in names]
            except (ValueError, RuntimeError, OSError) as error:
                found["missionlist"] = problem("recorder", None, game, f"Cannot read the game's mission list: {error}")
        manifests = record_manifests(arch["mission"], [script for map_id, script in missions
                                                       if script in scripts and not found.get("recorder") and not found["mission"]])
        for map_id, script in missions:
            found[map_id] = archive_problem(resolve(game, *Path(prof.map_relpath(map_id)).parts), game)
            if found["mission"]:
                continue
            if script not in scripts:
                found[script] = problem("incomplete", arch["mission"], game, f"Mission archive has no {script}.")
            elif not found.get("recorder"):
                try:
                    setup = manifests[script]
                    if isinstance(setup, Exception):
                        raise setup
                    for rel, _ in data_files(setup):
                        found[rel] = archive_problem(resolve(game, *Path(rel).parts), game)
                    for i, row in enumerate(script_chain(map_id, setup, scripts).manifest["scripts"]):
                        if "error" in row:
                            found[(script, i)] = problem("incomplete", arch["mission"], game, f"{script}: {row['error']}")
                    if recorded_assets is not None:
                        recorded_assets.append({"map": map_id, **mission_assets(setup, map_id)})
                except (ValueError, RuntimeError, OSError) as error:
                    found[script] = problem("recorder", None, game, f"Cannot record {script}: {error}")
        maps = []
    found = [*found.values(), archive_problem(resolve(game, prof.side_dir), game), program_problem(game, family=prof.id)]
    roots = mission_roots(game) if prof.lua_version == "4.0" else {}
    for map_id in maps:
        found += map_problems(map_id, game, scripts, roots)
    return tidy(found)


def record_manifests(mission_archive, scripts):
    """Each script's recorded manifest (or the error recording it raised), several recorded at once."""
    from concurrent.futures import ThreadPoolExecutor

    def one(script):
        try:
            return zero_family.read_mission_manifest(mission_archive, script)
        except (ValueError, RuntimeError, OSError) as error:
            return error
    unique = list(dict.fromkeys(scripts))
    with ThreadPoolExecutor(max_workers=max(1, min(16, os.cpu_count() or 1, len(unique) or 1))) as pool:
        return dict(zip(unique, pool.map(one, unique)))


class only_add_ons:
    """Reads the installation with only these add-ons (BFE_SKIP_ADDONS naming
    the others) while it lasts."""

    def __init__(self, game, names):
        self.game, self.names = game, set(names)

    def __enter__(self):
        self.before = os.environ.get("BFE_SKIP_ADDONS")
        others = {add_on.name for add_on in zero_addon.add_ons(self.game, everything=True)} - self.names
        os.environ["BFE_SKIP_ADDONS"] = ",".join(sorted(zero_addon.skipped() | others))
        return self

    def __exit__(self, *_):
        if self.before is None:
            os.environ.pop("BFE_SKIP_ADDONS", None)
        else:
            os.environ["BFE_SKIP_ADDONS"] = self.before


def add_on_report(game=GAME, stock=()):
    """Each installed add-on, those a run leaves out too: its name, folder,
    the maps it lists (those the game doesn't have itself), and what keeps
    it out (problems: its own files can't be read) or one of its maps out
    (each map's problems)."""
    reports, listed = [], {map_id.lower() for map_id in stock}
    for add_on in zero_addon.add_ons(game, everything=True):
        report = {"name": add_on.name, "folder": add_on.folder.name, "maps": [], "problems": []}
        reports.append(report)
        # Its own scripts and text, which every run reads (the catalog lists
        # its maps, the battles' setup, the names), each an archive.
        own = [add_on.script] + [path for path in (zero_addon.child(add_on.root, name) for name in ("mission.lvl", "core.lvl")) if path]
        report["problems"] = [found for found in (archive_problem(path, game) for path in own) if found]
        if report["problems"]:
            continue
        reading = add_on.script
        try:
            entries = zero_addon.add_on_maps(add_on)
            for reading in own[1:]:
                if reading.name.lower() == "core.lvl":
                    read_localization(reading.read_bytes())
                else:
                    for chunk in mission_scripts(reading.read_bytes()).values():
                        mission_setup(chunk)
        except UNREADABLE as error:
            report["problems"].append(unreadable(reading, game, error))
            continue
        for entry in entries:
            map_id = entry["mapluafile"].lower()
            if map_id in listed:
                continue  # the game's own map, or listed already: the menu keeps the first
            listed.add(map_id)
            report["maps"].append({"id": map_id, "name": entry.get("showstr") or map_id, "problems": []})
    # The maps' own problems, and their names, with every readable add-on there.
    with only_add_ons(game, [report["name"] for report in reports if not report["problems"]]):
        from zero_spawn_screen import display_text
        try:
            scripts, roots = zero_addon.missions(game), mission_roots(game)
            locl = zero_addon.localization(game)
        except UNREADABLE:
            scripts, roots, locl = {}, {}, {}
        for report in reports:
            for entry in report["maps"]:
                entry["name"] = display_text(locl, entry["name"]) or entry["name"]
                try:
                    entry["problems"] = map_problems(entry["id"], game, scripts, roots, add_on=True)
                except UNREADABLE as error:
                    entry["problems"] = [problem("unreadable", None, game, f"Its files can't be read ({error}).")]
    return reports


def check(game=GAME, family=None):
    """The installation's check: ok when nothing keeps the game itself from
    preparing, with its problems, the stock maps' ids, the add-ons
    (add_on_report) and the language the copy is in (zero_language.found).
    Reads only; writes nothing."""
    from zero_shell import archives, ia_maps
    prof = zero_family.profile(family)
    game = Path(game)
    if not game.is_dir():
        matched = spelled(game)
        if matched and matched.is_dir():
            game = matched
    assets = []
    problems = stock_problems(game, family=prof.id, recorded_assets=assets)
    if prof.lua_version == "4.0":
        try:
            stock = ia_maps(archives(game, family=prof.id)["shell"].read_bytes())
        except UNREADABLE:
            stock = []
        try:
            add_ons = add_on_report(game, stock) if game.is_dir() else []
        except UNREADABLE as error:
            add_ons = []
            problems.append(problem("unreadable", install_dir(game) / prof.addon_dir, game, f"The add-ons can't be read ({error})."))
    else:
        from zero_mission2 import OPENING_MISSIONS
        stock = list(dict.fromkeys(a["map"] for a in assets)) or list(OPENING_MISSIONS)
        add_ons = []
    counts = {}
    if prof.id == zero_family.SWBF2 and not problems:
        # One preparation step per map, side and sound bank, however many missions share them.
        counts["counts"] = {"maps": len(stock), "missions": len(assets), "sides": len({s for a in assets for s in a["sides"]}),
                            "sublevels": len({b for a in assets for b in a["sound"]})}
    return {**counts, "ok": not problems, "game": str(install_root(game)), "problems": problems, "maps": stock, "addOns": add_ons,
            "language": zero_language.found(game, family=prof.id), "notes": notes(game, family=prof.id) if game.is_dir() else []}
