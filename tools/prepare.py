#!/usr/bin/env python3
"""Prepare everything the game reads from an installation, in one run.

    BFE_GAME_DIR=<install> BFE_CONTENT_DIR=<out> python3 tools/prepare.py [--jobs N]

The desktop app runs this on first launch with its bundled toolchain
(docs/desktop.md); from a checkout it fills public/ like the separate tools.
Steps (keys in brackets), each after the ones it needs:

1. [catalog]        the front end's map catalog, loading pictures and movie list
                    (tools/zero_shell.py), the add-ons' maps included (tools/zero_addon.py)
2. [side:<side>]    every army and local force the catalog's battles field
                    (tools/extract.py --only side)
3. [map:<map>]      every map of the catalog with all its battles' sides
                    (extract.py <map> --side ... --skip-shared)
4. [common]         after the sides: what every side shares, clips, effects,
                    HUD art (extract.py --only common)
5. [shell]          after common: the menus' textures and strings, music and sounds
6. [catalog-update] after the maps: the catalog again, marking the maps extracted
7. [environment]    after the maps: the effects their placed objects carry
                    (fountains, steam, torches, smoke, mist; tools/zero_environment.py)
8. [hud]            after the shell: 4x HUD and font atlases (tools/upscale_hud.py; needs Pillow)
9. [audio:<sub>]    after catalog-update: the Enhanced sound per battle (tools/enhance_audio.py;
                    needs numpy, scipy, soundfile and soxr, and ffmpeg)
10. [textures]      after everything that writes textures: KTX2 copies (tools/ktx2.py;
                    needs KTX-Software's `ktx`). The steps before leave them to it
                    (BFE_TEXTURES_LATER), so the game plays from the PNGs until it is done;
                    each texture is encoded once a run (BFE_KTX2_CACHE)

The movies are not converted: the catalog step lists where each one is in the
game's own archives, and the client plays the Bink files from there.

Steps 1-8 make the game playable ("core"); the rest refine it. Steps run as
soon as what they need is done and the cores allow (--jobs): the sides and
maps several at once (as memory allows), then Enhanced Sound for the prepared
battles. The game can start once the sides,
common and shell steps and one map are done, which the "playable" event
announces. The desktop app keeps its loader up until all of them are done.
A step that completes is recorded in <out>/.prepare.json and skipped next
time, so an interrupted run resumes. The add-ons a run read are recorded
too (addOns), so one installed or removed since runs what lists them again
(ADD_ON_STEPS). A step whose tool is unavailable is skipped and reported,
not failed. One run at a time per output folder: a
second run finds <out>/.prepare.lock held, reports "busy" and exits without
touching it.

--no-enhanced-sound leaves the audio steps out (the player's choice: the
game plays the original sound without them), and .prepare.json records that
the folder lacks them (extras: enhancedSound false, and soundSteps, how many),
so the run is still complete. A later run without the flag prepares only
them.

An add-on's map that can't be prepared is left out, not failed: tools/
prepare_check.py looks at every add-on first (one whose own files can't be
read is left out whole, BFE_SKIP_ADDONS; a map needing a file nobody has,
by itself), and a step of an add-on's map, or of an army only add-on maps
field, that fails leaves its maps out (their output removed, so the menu
offers them no more). .prepare.json lists them (addOnFailures) and the run
is complete when the game's own content is. A failed add-on sound step
(audio) or effects (environment) leaves only that part out. Every run tries
them again.

BFE_DEFER_EXTRAS=1 in the environment leaves every optional step ("extra":
the Enhanced sound, the KTX2 textures) for a later run and finishes the record
as complete without them: the desktop app's PLAY NOW, once the core is done.
The Enhanced sound is recorded as missing (extras), so a later run adds it.
BFE_LOW_PRIORITY=1 runs the tools at a lower priority (below normal on
Windows, niceness 10 elsewhere); the steps they start inherit it.
BFE_CLIENT_PID=<process> ends the run, with every tool it started, soon after
that program is gone: one that crashed or was ended cannot stop its tools, and
they would keep the cores, the memory and the folder's lock (follow_client).
BFE_KEEP_COMPLETE=1 (the menu's background run of the optional work) keeps a
complete record complete while the run goes on, so a run stopped for a battle
does not leave the game looking unfinished; the end of the run records as usual.
A run of it that cannot start (the 2005 mission recorder missing) leaves the
record as it was, and an optional step that fails is tried again by a later run.
--additions runs none of the steps: it adds to content already prepared the
files that were added since and that one quick tool makes (the 2004 end of
battle's picture, cockpits, capes and rider poses, and either game's list of
its maps' suns), and leaves the preparation's record as it is.

The first line a run prints describes the computer (system, cores, memory,
free disk and the drive's kind where cheaply known) for a prepare.log a player
sends.

--check looks at the installation and stops there, writing nothing: one
"check" event (tools/prepare_check.py), with how much a run would prepare
(counts) for the desktop app's estimate.

A copy in any language prepares as it is: the tools read English where the
copy has it and the copy's own language otherwise (tools/zero_language.py).
The check's event says which (language), and a run's first line does.

Progress goes to stdout as lines starting with "@@" followed by JSON; the
tools' own output passes through between them. A tool a step runs may say how
far it is with a line @@{"event": "progress", "progress": 0.4} (it is asked to
by BFE_STEP_PROGRESS in its environment): that goes on as a "running" step
event of its step with that progress.
"""

import argparse
import errno
import importlib.util
import json
import os
import queue
import re
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time
from collections import deque
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from pathlib import Path

import zero_addon
import zero_family
import zero_language
import zero_memory
from zero_outputs2 import same_or_moved
from zero_addon import add_ons, missions
from zero_paths import GAME, PUBLIC, install_dir, install_root, plain, resolve, shown_from_install, write_text_lf
from zero_retry import replace, rmtree

TOOLS = Path(__file__).resolve().parent
# Re-exports the armies when it moves (stored as the state's muzzleVersion):
# 1: held weapon anchors. 2: soldiers' CollisionScale, for fall damage. 3: the
# AI class records name every property the tools know (AmbientSound, which
# 7be608c taught them without a new generation, so sides prepared since
# differed from the server's), and an add-on army's path is recorded as
# spelled on disk on every platform (tools/zero_addon.py child). The 2005
# armies' craft rigs (sides/<side>/craftrigs.*, presentation only) need no new
# number: a set prepared without them plays as before, its craft unposed.
CONTENT_VERSION = json.loads((TOOLS / "content-version.json").read_text(encoding="utf-8"))
SIDE_EXPORT_VERSION = CONTENT_VERSION["sides"]
MAP_IMPORT_VERSION = CONTENT_VERSION["maps"]  # 1: FOLG grid/scatter and painted mesh collision rules. 2: collision filed under the model a class draws. 3: every battle of a map (both eras), vehicle effects and sounds, posts' map icons. 4: haze, dust, snow, sky models and attached effects on every map. 5: turrets' damage effects and pieces, walkers' dying explosions. 6: geometry attached to placed props' hardpoints (Jabba, the rancor, sarlacc tentacles). 7: animated props and doors live, with their clips (props_anims.bin). 8: their bone-hung collision shapes (the closed trapdoor is solid). 9: soft-skinned props keep their bones' weights (the sarlacc tentacle, Jabba, the rancor), every Animation, AnimationTrigger and AttachTrigger of an animated prop, and the death regions a battle's script names (the sarlacc pit's Sarlac01). Hover suspension springs and walker foot bottoms/rules. 10: destructible command posts live (the shield generator, the Techno Union ships, the forward command center, the bunker control panel), their death clips and kill regions, the objective map icon and Info voice-over. 11: walker aimer and barrel records as the original game groups them, leg pairs (walkers stand on their legs), FireOutsideLimits per aimer. 12: traps live (Endor's Ewok log traps: their swing and build clips, build pad and DeathEffect), no longer baked; the power-ups the world places (props.json items; Yavin 4: Arena's health power-up). 13: the same bits on every platform: spawn paths' and posts' yaws, the sun's direction, foliage and collision shapes turned by tools/portable_math.py, not the platform's sin, cos and atan2 (Windows' differ from glibc's in the last bit), and an add-on map's recorded paths spelled as on disk. 14: flyers' takeoff clips (landing gear, gear doors, the X-wing's S-foils), drawn by flight state and left out of the content fingerprint. 15: the sky's flyers (SkyObject: sky/ beside map.json, for the battles that load their models; presentation only, outside the content fingerprint, so map.json and every fingerprinted file come out as at 14). 16: the Enhanced sky's flyers: every class of a battle's era (sky/flyers.json `enhanced`, with each class's era) and their models from the side archives, Bespin: Platforms' among them; presentation only, so the fingerprinted files come out as at 15.
# Map generation 17 keeps the 2004 Detail surfaces stationary while Scroll
# surfaces continue to animate. Existing maps are refreshed on update.
# Map generation 18 restores 2004 command post holograms on maps whose
# first objective has no hologram.
# Map generation 19 keeps the middle of each collision part a vehicle marks
# for missiles to steer for.
# Map generation 20 keeps the fish each battle's script puts in the water, and
# their pictures; only drawn, and outside the play digest.
# Map generation 21 keeps each charge level of a turret's bolt and its blast.
# What every side shares (the common step) moves with this: 2: the Hoth dish
# turret gunner's human_dishcannon_9pose clip. Stored as commonVersion.
COMMON_VERSION = CONTENT_VERSION["common"]
STATE_VERSION = CONTENT_VERSION["state"]  # 2: sides and common are steps of their own, a map is one step
# What the installed add-ons (GameData/AddOn, tools/zero_addon.py) change in
# steps that are done: the catalog lists their maps and flyovers, common
# takes their armies' clips and their maps' effects, and catalog-update marks
# their maps ready. Their maps, armies and sound are steps of their own.
ADD_ON_STEPS = ("catalog", "common", "catalog-update")
ERA_TEAMS = zero_family.profile().era_teams
SIDE_NAMES = zero_family.profile().side_names


OUTPUT = threading.Lock()


def say(line):
    with OUTPUT:
        print(line, flush=True)


def emit(kind, **fields):
    say("@@" + json.dumps({"event": kind, "time": time.time(), **fields}))


def add_on_names(game=GAME):
    """The installed add-ons' names (their folders', lower case), sorted: what
    .prepare.json's addOns records and the client compares. Those
    a run leaves out are installed too."""
    return sorted(add_on.name for add_on in add_ons(game, everything=True))


class State:
    def __init__(self, path, installed=None, skipped=None):
        self.path = path
        try:
            self.data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            self.data = {}
        loaded_done = list(self.data.get("done", [])) if isinstance(self.data.get("done"), list) else None
        # The same copy by another spelling (letter case, a short 8.3 name, a link or junction on the way), or
        # one that moved here (its old folder gone: another drive letter, a renamed user, another computer),
        # keeps its progress, recorded under the spelling of this run, which the client compares next.
        if self.data.get("version") != STATE_VERSION or not same_or_moved(self.data.get("game"), GAME):
            self.data = {"version": STATE_VERSION, "game": str(GAME), "done": []}
        self.data["game"] = str(GAME)
        self.upgrade_fish = self.data.get("mapImportVersion") == 19 and MAP_IMPORT_VERSION == 20
        if not self.upgrade_fish and self.data.get("mapImportVersion") != MAP_IMPORT_VERSION:
            # Reuse armies, audio and HUD; only map products and their
            # derived catalog/environment/texture stages need rebuilding.
            self.data["done"] = [key for key in self.data["done"]
                                 if not key.startswith("map:") and key not in
                                 ("catalog-update", "environment", "textures")]
            # The shared step has the vehicle crews' squad orders in the game's language since the
            # 2004 maps of generation 19.
            if not zero_family.is_swbf2() and (self.data.get("mapImportVersion") or 0) < 19:
                self.data["done"] = [key for key in self.data["done"] if key != "common"]
        self.data["mapImportVersion"] = MAP_IMPORT_VERSION
        # Re-export the armies when what a side exports changed. Preserve
        # completed maps/audio: their output does not depend on it.
        if self.data.get("muzzleVersion") != SIDE_EXPORT_VERSION:
            self.data["done"] = [key for key in self.data["done"] if not key.startswith("side:")]
            self.data["muzzleVersion"] = SIDE_EXPORT_VERSION
        # Re-export what every side shares (its clips) when it changed; the
        # armies, maps and audio stand.
        if self.data.get("commonVersion") != COMMON_VERSION:
            self.data["done"] = [key for key in self.data["done"] if key != "common"]
            self.data["commonVersion"] = COMMON_VERSION
        # Add-ons installed or removed since (none recorded: prepared before
        # add-ons were read, as Jabba's Palace was missed): what lists them
        # runs again.
        # So do add-ons left out (or no longer left out) since: one whose
        # files can't be read isn't read at all (zero_addon.skipped).
        installed = add_on_names(GAME) if installed is None else list(installed)
        skipped = sorted(zero_addon.skipped()) if skipped is None else sorted(skipped)
        if self.data.get("addOns", []) != installed or self.data.get("skippedAddOns", []) != skipped:
            self.data["done"] = [key for key in self.data["done"] if key not in ADD_ON_STEPS]
            self.data["addOns"] = installed
            self.data["skippedAddOns"] = skipped
        # A run in progress is not complete, whatever the last one recorded; except the menu's
        # background run of the optional work (BFE_KEEP_COMPLETE=1) on a record that was complete
        # and needs no step of its core again: the game plays from it meanwhile, and a run stopped
        # for a battle must not leave it looking unfinished.
        keep = (os.environ.get("BFE_KEEP_COMPLETE") == "1" and self.data.get("complete") is True
                and self.data.get("done") == loaded_done)
        # The menu's background run keeps the record complete: an optional step it cannot do leaves
        # the sound Classic (recorded as missing), never the game unprepared.
        self.kept = keep
        if not keep:
            for key in ("complete", "finished", "failed", "failures", "skipped", "addOnFailures"):
                self.data.pop(key, None)

    def done(self, key):
        return key in self.data["done"]

    def mark(self, key):
        if key not in self.data["done"]:
            self.data["done"].append(key)
        self.save()

    def unmark(self, key):
        """The step runs again next time (its output was removed)."""
        if key in self.data["done"]:
            self.data["done"].remove(key)
            self.save()

    def save(self, **extra):
        self.data.update(extra)
        self.path.parent.mkdir(parents=True, exist_ok=True)
        temp = self.path.with_suffix(".tmp")
        write_text_lf(temp, json.dumps(self.data, indent=1))
        replace(temp, self.path)


def has_modules(*names):
    return all(importlib.util.find_spec(name) is not None for name in names)


def ffmpeg_ok():
    return shutil.which("ffmpeg") is not None


def ktx_ok():
    if os.environ.get("KTX2_ENCODER") == "off":
        return False
    encoder = os.environ.get("KTX2_ENCODER")
    return bool(encoder and Path(encoder).exists()) or shutil.which("ktx") is not None


class Ran:
    """A tool's run: true when it succeeded, with the last lines it printed
    (why: what a failed step reports)."""

    def __init__(self, ok, tail=(), returncode=None):
        self.ok, self.tail, self.returncode = ok, list(tail), returncode

    def __bool__(self):
        return self.ok


# The step (see step()) the running thread works on, set by run_steps.
STEP = threading.local()
# The texture encoders each extraction may run: its share of the cores (run_steps sets it).
TEXTURE_SHARE = [1]


def progress_of(line):
    """The fraction a tool's @@ progress line says, or None for any other line."""
    try:
        event = json.loads(line[2:]) if line.startswith("@@") else None
        part = float(event["progress"]) if isinstance(event, dict) and event.get("event") == "progress" else None
    except (ValueError, TypeError, KeyError):
        return None
    return None if part is None or part != part else min(max(part, 0.), 1.)

def step_priority():
    """The creation flags of a tool a step starts: below normal on Windows under BFE_LOW_PRIORITY. Windows
    passes that class on to children by itself, but not every system that runs Windows programs does."""
    if sys.platform == "win32" and os.environ.get("BFE_LOW_PRIORITY") == "1":
        return 0x4000  # BELOW_NORMAL_PRIORITY_CLASS
    return 0


def run_tool(script, *args, prefix="", env=None):
    """Runs a tool with this interpreter; a Ran, true when it succeeds. Its
    output passes through, each line led by prefix when tools run side by
    side, but for the progress it reports inside a step (the module's
    notes). After a lock handover (handed_lock) the tool gets no standard
    input, so that it cannot keep the lock after this run ends."""
    command = [sys.executable, "-u", str(TOOLS / script), *map(str, args)]
    say(f"{prefix}$ " + " ".join(command[2:]))
    item = getattr(STEP, "item", None)
    if item:
        env = dict(os.environ if env is None else env, BFE_STEP_PROGRESS="1")
        if batch_of(item[0]) or item[0].startswith("effects:"):
            # Extractions and effects packs side by side share the cores for their texture encoders.
            env["BFE_TEXTURE_JOBS"] = str(TEXTURE_SHARE[0])
    child = subprocess.Popen(command, cwd=TOOLS.parent, env=env, stdin=subprocess.DEVNULL if client_lock_requested() else None,
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             text=True, encoding="utf-8", errors="replace", bufsize=1, creationflags=step_priority())
    tail, full = deque(maxlen=12), []
    for line in child.stdout:
        part = progress_of(line) if item else None
        if part is not None:
            emit("step", key=item[0], label=item[2], phase=item[1], weight=item[3], status="running", progress=round(part, 3))
            continue
        say(prefix + line.rstrip("\n"))
        if line.strip():
            tail.append(line.strip())
        if says_full(line):
            full = [line.strip()]  # an encoder's own words, before its tool's long last ones
    returncode = child.wait()
    return Ran(returncode == 0, [*full, *tail], returncode)


def why(result):
    """What a failed step ended with, for the player: its tool's last line
    that isn't part of a traceback's frames, paths from GameData on."""
    for line in reversed(getattr(result, "tail", None) or []):
        if not line.startswith(("Traceback", 'File "', "^", "~")):
            return shown_from_install(line, GAME)[:300]
    return "It stopped with an error. The preparation log has the details."


# What a system says when the drive is full.
NO_SPACE = ("no space left", "errno 28", "winerror 112", "not enough space on the disk", "disk full", "disk quota",
            "errno 122")
# What a system says when it, not the game's files and not these tools, stopped a step: no room, no
# permission, a file another program holds, no memory.
COMPUTER_FAULTS = (*NO_SPACE, "permission denied", "errno 13", "access is denied", "winerror 5]", "being used by another process",
                   "winerror 32", "read-only file system", "errno 30", "write protected", "winerror 19]",
                   "memoryerror", "cannot allocate memory", "winerror 8]", "winerror 1455")


# A step that failed with less than this free failed for want of room, whatever it said: the sound
# library only says "System error".
LEAST_ROOM = 32 * 1024 * 1024


def says_full(line):
    return any(mark in str(line).lower() for mark in NO_SPACE)


def drive_full(result):
    """Whether a step failed because the drive is full."""
    if result:
        return False
    if any(says_full(line) for line in getattr(result, "tail", None) or ()):
        return True
    try:
        return shutil.disk_usage(PUBLIC).free < LEAST_ROOM
    except OSError:
        return False


def cause(result):
    """Whose fault a failed step most likely is, for the advice the player is given with it: "computer" when
    the system refused (no room on the drive, a file another program holds, no permission, no memory), "copy"
    when the step's last words name a file of the game (missing, cut or unreadable), else "program": a fault of
    the preparation itself. Only a fault of the copy is cured by repairing the copy, so only then is the
    player sent to verify the game's files."""
    text = "\n".join(str(line) for line in (getattr(result, "tail", None) or []))
    low = text.lower()
    if any(mark in low for mark in COMPUTER_FAULTS):
        return "computer"
    try:
        if str(install_dir(GAME)) in text:
            return "copy"
    except (IndexError, OSError, ValueError):
        pass
    if str(GAME) in text:
        return "copy"
    return "program"


def addon_content_error(result):
    """Only a diagnostic identifying bad input may leave out an add-on
    product (struct.error: a record cut short or of the wrong size). An
    unexpected tool exit, including a signal, fails the run."""
    if getattr(result, "returncode", None) not in (None, 1) or cause(result) == "computer":
        return False
    message = why(result).lower().removeprefix("extraction failed: ").removeprefix("valueerror: ")
    if message.startswith(("it came out empty: no world", "its army ", "no archive for ",
                            "struct.error: ", "collision polygon cannot be triangulated",
                            "scenery exceeds map geometry file capacity", "nonfinite world position", "invalid treeline placement",
                            "invalid model identifier", "invalid particle framesize", "expected a ucfb archive")):
        return True
    if message.startswith(("unsupported ", "invalid ", "incomplete ", "truncated ", "terrain patch ",
                           "missing ", "unreadable ", "could not read ", "cannot read ")):
        return bool(re.search(r"\.lvl\b|\b(terrain|model|army|archive|effect|geometry|vehicle|texture)\b", message))
    return message.endswith(": not a valid ucfb map archive") and ".lvl" in message


def plainly(error, during):
    """A failed run's message for the player: what it was doing, the file it was at (the game's from GameData on)
    and why, and what to do. Never empty and never a bare exception name alone."""
    path = getattr(error, "filename", None)
    reason = (getattr(error, "strerror", None) or str(error).strip() or type(error).__name__).rstrip(".")
    ours = path is not None and plain(path).startswith(plain(PUBLIC))
    shown = shown_from_install(str(path), GAME) if path is not None else None
    if shown and shown in reason:
        shown = None
    advice = ("Check that the drive has free space and that Battlefront Eternal can write to that folder, then choose "
              "TRY AGAIN." if ours else
              "Check that the game folder is complete (repair it in Steam or GOG, or install it again from its disc), "
              "then choose TRY AGAIN.")
    return f"Preparation stopped while {during}: {f'{shown}: ' if shown else ''}{reason}. {advice} The preparation log has the details."


def mission_sides(*, game=None):
    """Every side each map's mission scripts read (SIDE\\<name>.lvl), by map
    id, from mission.lvl and the add-ons'. Empty when the install or its
    scripts are missing."""
    try:
        from zero_lua import mission_setup
        scripts = missions(game if game is not None else GAME)
    except (OSError, ImportError, ValueError):
        return {}
    sides = {}
    for name, chunk in scripts.items():
        map_id = name[:4].lower()
        try:
            found = mission_setup(chunk)["sides"]
        except Exception:  # noqa: BLE001 - one odd script must not stop the plan
            continue
        for side in found:
            if side not in sides.setdefault(map_id, []):
                sides[map_id].append(side)
    return sides


def catalog():
    try:
        return json.loads((PUBLIC / "common" / "shell" / "shell.json").read_text(encoding="utf-8"))["maps"]
    except (OSError, ValueError, KeyError):
        return []


def mission_sublevels(maps, locals_of, *, game=None):
    """Each map's sound sub-levels (the Enhanced sound's units of work), by
    map id, from the sound archive each of its missions reads
    ("sound\\bes.lvl;bes1cw"): known before any map is extracted, so the
    sound steps are in the plan from the start."""
    try:
        from zero_lua import calls, load, mission_setup
        from zero_sound import read_mission_audio
        scripts = missions(game if game is not None else GAME)
    except (OSError, ImportError, ValueError):
        return {}
    found = {}
    for entry in maps:
        map_id = entry["id"]
        for mission in sorted((m for m in scripts if m.startswith(map_id)), key=lambda m: m.endswith("_h")):
            try:
                setup = mission_setup(scripts[mission])
                if not any(side in setup["sides"] for side in map_sides(entry, locals_of)):
                    continue
                banks = read_mission_audio(calls(load(scripts[mission])))["banks"]
            except Exception:  # noqa: BLE001 - one odd script must not stop the plan
                continue
            for bank in banks[:1]:
                sub = bank.split("\\")[-1].partition(";")[2]
                if sub and sub not in found.setdefault(map_id, []):
                    found[map_id].append(sub)
    return found


def map_sides(entry, locals_of):
    """The sides a map's battles field, in era order: its playable teams,
    then the locals its missions read (Kashyyyk's Wookiees, Mos Eisley's
    Jawas), never a playable team but loaded by the battle."""
    teams = []
    for era in entry.get("eras", {}).values():
        for team in era.get("teams") or []:
            if team not in teams:
                teams.append(team)
    for side in locals_of.get(entry["id"], []):
        if side not in teams:
            teams.append(side)
    return teams


# What a step of a left-out add-on map returns instead of running.
LEFT_OUT = Ran(False, ["Its add-on map was left out."])
# Add-ons left out by whoever started the tool (BFE_SKIP_ADDONS), besides
# those a run finds it can't read.
SKIPPED_BEFORE = frozenset(zero_addon.skipped())


class AddOnRun:
    """The add-ons' maps in this run (map id -> add-on folder and name), the
    ones left out, and what was left out of the rest: .prepare.json's
    addOnFailures, each {addOn, map, name, part, step, reason}, part being
    "add-on" (its own files can't be read: all of it), "map", or the "sound"
    or "effects" of a map that stays."""

    def __init__(self, maps=None):
        self.lock = threading.Lock()
        self.reset(maps)

    def reset(self, maps=None):
        self.maps = dict(maps or {})
        self.left_out = set()
        self.failures = []
        self.changed = False  # output was removed: the catalog is made again

    def out(self, map_id):
        with self.lock:
            return map_id in self.left_out

    def record(self, add_on, map_id, name, part, step, reason):
        with self.lock:
            self.failures.append({"addOn": add_on, "map": map_id, "name": name, "part": part, "step": step, "reason": reason})

    def leave_out(self, map_id, step, reason, state):
        """Leaves an add-on's map out: recorded once, its map step to run
        again next time, and what it wrote removed, so the catalog marks it
        not extracted and the menu doesn't offer it."""
        with self.lock:
            if map_id in self.left_out:
                return
            self.left_out.add(map_id)
        add_on, name = self.maps.get(map_id, (None, map_id))
        self.record(add_on, map_id, name, "map", step, reason)
        if state.done(f"map:{map_id}"):
            state.unmark(f"map:{map_id}")
            self.changed = True
        self.changed = remove_map(map_id) or self.changed

    def note(self, map_id, part, step, reason):
        """Only a part of a map that stays: its Enhanced sound, its effects."""
        add_on, name = self.maps.get(map_id, (None, map_id))
        self.record(add_on, map_id, name, part, step, reason)


RUN = AddOnRun()


def unusable(key):
    """Why an add-on's map or army that prepared came out with nothing the
    game can use, or None. The tools read what they can of an archive, so
    a broken one can come out empty: a map with no world or command posts
    to spawn at, an army with no units."""
    kind, _, name = key.partition(":")
    try:
        if kind == "map":
            world = json.loads((PUBLIC / "maps" / name / "map.json").read_text(encoding="utf-8"))
            if not world.get("meshes") or not world.get("commandPosts"):
                return "It came out empty: no world or command posts the game can use."
        elif kind == "side":
            if not json.loads((PUBLIC / "sides" / name / "units.json").read_text(encoding="utf-8")).get("units"):
                return f"Its army {name} came out with no units the game can use."
    except (OSError, ValueError, AttributeError):
        return "Its prepared files are missing or unreadable."
    return None


def left_out(item):
    """Whether a step is only for add-on maps all left out."""
    owners = needs(item)["maps"]
    return bool(owners) and all(RUN.out(map_id) for map_id in owners)


def remove_map(map_id):
    """Removes a left-out map's output folder; whether there was one. Only
    an add-on map's, and only one named as map ids are."""
    folder = PUBLIC / "maps" / map_id
    if not re.fullmatch(r"[a-z0-9_]+", map_id) or not folder.is_dir():
        return False
    rmtree(folder, ignore_errors=True)
    return True


# The private memory one extraction (a map or an army) is planned to need with its archives mapped:
# about the largest measured (2004 maps 268-639 MB, 2005 maps up to 321 MB, armies 243 MB).
EXTRACTION_MB = {"swbf1": 500, "swbf2": 350}
# A 2004 map reads its armies whole: with a mod that has 5 GB of them most maps held about 2 GB, but its own
# large ones about 4 GB, and four of those run side by side.
ARMY_SHARE = 0.6


def plan_armies(replaces):
    """Plans a 2004 mod's extractions with the size of the army archives it replaces."""
    size = sum(path.stat().st_size for target, path in replaces.items() if target.startswith("side/"))
    EXTRACTION_MB["swbf1"] = 500 + int(size * ARMY_SHARE) // zero_memory.MB


def extraction_workers(jobs, free=None, total=None, running=0):
    """Extractions side by side: as many as the cores allow, at most six, that the tools' memory
    holds at EXTRACTION_MB each; at least two, jobs permitting, unless a mod's huge armies make each
    one too large for that (plan_armies). The tools' memory: what is free now
    and what the `running` extractions were planned at (no longer free, but theirs), less the
    smallest reserve (zero_memory.RESERVE_MIN), at most the ceiling. An extraction is short and its
    archives are mapped from the files (only its private memory counts): the eighth of the computer
    the sound stage keeps free held a 12-core computer with 2.6 GB free to two maps at a time, while
    the effects packs beside them ran twelve at once (2005, 529 s of which 360 s two at a time).
    The 2005 game's extractions ran two at a time on every computer before (when each held its
    archives, up to 2.3 GB)."""
    per = EXTRACTION_MB["swbf2" if zero_family.is_swbf2() else "swbf1"] * zero_memory.MB
    if free is None:
        free = zero_memory.available()
    room = zero_memory.UNKNOWN if free is None else free + running * per - zero_memory.RESERVE_MIN
    budget = min(max(512 * zero_memory.MB, room), ceiling(jobs))
    least = 2 if per <= zero_memory.GB else 1
    return max(min(least, jobs), min(jobs, budget // per, 6))


def step(key, phase, label, weight, available, action, after=(), cores=1, maps=(), group=None):
    """A step: (key, phase, label, weight, available, action, needs), needs
    being the keys (or key prefixes ending in ":") it runs after, the
    cores it keeps busy, the add-on maps it is for (its failure leaves
    them out instead of failing the run), and its group: (name, a function
    giving how many of the group may run at once), asked when one of it is
    ready to start."""
    return (key, phase, label, weight, available, action,
            {"after": tuple(after), "cores": cores, "maps": tuple(maps), "group": group})


def needs(item):
    return item[6] if len(item) > 6 else {"after": (), "cores": 1, "maps": (), "group": None}


def audio_jobs(jobs):
    """Encoders the texture step runs: a share of the cores."""
    return max(2, min(4, jobs // 2))


# Battles in the Enhanced sound process's hands at once (SoundStage): enough that while some are in
# their last long items, the short ones of the others keep its workers busy.
SOUND_QUEUED = 4


def sound_step_cores(jobs):
    """The cores a sound step counts: the sound process's workers, shared by the battles in its
    hands (as many battles as the cores allow, at most SOUND_QUEUED)."""
    return max(1, jobs // SOUND_QUEUED)



def ceiling(jobs):
    """The most private memory the preparation's tools plan with at once, however much more is free:
    256 MB a core, at least 1.5 GB (an 8-core computer: 2 GB). Light enough to leave the computer
    usable; the work is laid out so that the cores still have enough to do within it."""
    return max(1536, 256 * jobs) * zero_memory.MB


def tool_budget(jobs, free=None, total=None):
    """What the tools may plan with: the memory free less the reserve, at most the ceiling."""
    return min(zero_memory.budget(free, total), ceiling(jobs))


def sound_ceiling(jobs, budget):
    """Only sound can borrow half the room above 14 GiB *after* the desktop reserve.
    Even an idle 16 GiB computer (or cgroup) has at most that much, and an unknown
    budget is only 4 GiB. Cap the increase at 512 MiB per core and 12 GiB in all."""
    usual = ceiling(jobs)
    extra = max(0, budget - 14 * zero_memory.GB) // 2
    return max(usual, min(usual + extra, 512 * jobs * zero_memory.MB, 12 * zero_memory.GB))


# The sound process's own memory beside its items (its interpreter and libraries, the battles in hand).
SOUND_SERVICE_MB = 160


def sound_plan(jobs, free=None, total=None, width=None, held=None):
    """The Enhanced sound service's share of the computer: (workers, bytes): a worker per core and
    the tools' memory (tool_budget) less what is held beside its items (held: this process's own
    private memory and the service's own, SOUND_SERVICE_MB), both scaled down by the desktop app's
    width (BFE_SOUND_WIDTH, after a preparation it could not finish). Its largest item (a 191 s
    four-channel stream, about 1.1 GB since the sound is shaped a block of frames at a time) runs
    even where that is less."""
    width = zero_memory.width() if width is None else width
    if held is None:
        held = zero_memory.own_private() + SOUND_SERVICE_MB * zero_memory.MB
    # This process's own memory is already gone from what is free: off the ceiling it comes, but off
    # the free memory only the service still to start does (counting it twice there planned a 12-core
    # computer with 2.6 GB free at 256 MB, one item at a time).
    service = min(held, SOUND_SERVICE_MB * zero_memory.MB)
    budget = zero_memory.budget(free, total)
    room = min(budget - service, sound_ceiling(jobs, budget) - held)
    room = max(256 * zero_memory.MB, int(room * width))
    workers = max(1, round(jobs * width))
    if jobs <= SOUND_SPARE_BELOW:
        # A core left for the desktop: on a two-core computer the whole stage at once froze it.
        workers = max(1, min(workers, jobs - 1))
    return workers, room


# Computers with this many cores or fewer keep one free of the sound's workers.
SOUND_SPARE_BELOW = 4


def sound_most(jobs, width=None, held=None):
    """A tight start can grow to the usual ceiling as other steps finish. Only a larger
    measured starting plan may exceed this (SoundStage takes the greater of the two)."""
    width = zero_memory.width() if width is None else width
    if held is None:
        held = zero_memory.own_private() + SOUND_SERVICE_MB * zero_memory.MB
    return max(256 * zero_memory.MB, int((ceiling(jobs) - held) * width))


def prewarm_sound():
    """Populate this run's bytecode cache once before workers import their libraries together.
    A forked pool already imports in its parent. Keep the libraries (and any import failure)
    out of the long-lived preparation process."""
    if not os.environ.get("PYTHONPYCACHEPREFIX"):
        return
    import multiprocessing
    if multiprocessing.get_all_start_methods()[0] == "fork":
        return
    load = "import sys; sys.path.insert(0, sys.argv[1]); import enhance_audio; enhance_audio.load_libraries()"
    try:
        subprocess.run([sys.executable, "-c", load, str(TOOLS)], cwd=TOOLS.parent,
                       stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                       timeout=60, check=True)
    except (OSError, subprocess.SubprocessError) as error:
        say(f"Could not prewarm Enhanced sound imports; continuing with normal startup: {error}")


class SoundStage:
    """The battles' Enhanced sound, made by one enhance_audio.py --serve process for the whole stage:
    one pool of workers within the tools' memory (sound_plan, worked out when the service starts,
    with the first battle after the maps and armies, whose memory is given back by then). Each sound
    step hands its battle over and waits for it, so a battle's progress, failure and resume stay its
    own step's; the service takes each battle's items as it comes, so the next battle's first items
    run beside the last ones of the battle before, and no step has processes of its own. QUEUED
    battles are in the service's hands at once. It ends after IDLE seconds with none, so its workers
    give their memory back. A battle the system ended for memory (a worker lost, the service killed,
    out of memory) is tried again in a new service at half the workers and memory, then a quarter,
    once the old one has ended: what it finished stays done."""

    QUEUED = SOUND_QUEUED
    IDLE = 3.0

    def __init__(self, jobs, battles=(), session=None):
        self.jobs = jobs
        self.lock = threading.Lock()
        # The battles in the plan's order and the stream session: their shared streams' treatments
        # are decided once, in that order, before the first battle's sound starts (plan_streams).
        self.battles = list(battles)
        self.session = session
        self.planned = threading.Lock()
        self.streams_planned = False
        self.service = None
        self.finished = set()  # services whose output has ended
        self.waiting = {}  # battle -> (the service it was handed to, the queue of its progress and end)
        self.share = 1  # 2, then 4, after the system ended a service for memory
        self.halved = None  # the service the share was last halved for
        self.idle = None
        self.most = 0  # the most the running service's memory may widen to (sound_most)

    def plan_streams(self):
        """enhance_audio.py --plan-streams, once: so the battles may start in any order."""
        with self.planned:
            if self.streams_planned:
                return
            if self.session and self.battles:
                run_tool("enhance_audio.py", "--plan-streams", *self.battles, "--stream-session", self.session)
            prewarm_sound()
            self.streams_planned = True

    def at_once(self):
        """The sound steps that run at once: the battles in the service's hands."""
        return self.QUEUED

    def start(self, workers, memory):
        """The service's process, reading battles on its standard input."""
        command = [sys.executable, "-u", str(TOOLS / "enhance_audio.py"), "--serve", "--jobs", str(workers),
                   "--memory-mb", str(memory // zero_memory.MB)]
        if self.most > memory:
            command += ["--memory-most-mb", str(self.most // zero_memory.MB)]
        if self.share > 1 or zero_memory.width() < 1:
            # Narrowed after memory ran out: no items past the plan, whatever is free.
            command += ["--least", "1"]
        say("$ " + " ".join(command[2:]))
        # On Windows below normal priority, which its workers and their encoders inherit: the desktop
        # and the game's own window stay responsive while the sound takes every core it was given.
        priority = getattr(subprocess, "BELOW_NORMAL_PRIORITY_CLASS", 0) if os.name == "nt" else 0
        return subprocess.Popen(command, cwd=TOOLS.parent, env=dict(os.environ, BFE_STEP_PROGRESS="1"),
                                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                text=True, encoding="utf-8", errors="replace", bufsize=1, creationflags=priority)

    def _service(self):
        """The running service, started when there is none (called with the lock held)."""
        if self.idle is not None:
            self.idle.cancel()
            self.idle = None
        if self.service is None or self.service in self.finished or self.service.poll() is not None:
            # What the planning left behind is given back first: the plan counts this process's own memory.
            zero_memory.give_back()
            workers, memory = sound_plan(self.jobs)
            workers = max(1, workers // self.share)
            memory = max(256 * zero_memory.MB, memory // self.share)
            self.most = max(memory, sound_most(self.jobs) // self.share)
            free = zero_memory.available()
            say(f"Enhanced sound: {workers} workers within {memory // zero_memory.MB} MB"
                + (f" ({free // zero_memory.MB} MB free)" if free is not None else ""))
            self.service = self.start(workers, memory)
            threading.Thread(target=self._read, args=(self.service,), daemon=True).start()
        return self.service

    def _read(self, service):
        """The service's output: each battle's progress and end to the step waiting for it, the rest
        to the log; when it ends, its end to every battle still in its hands."""
        tail, full = deque(maxlen=12), []
        for line in service.stdout:
            event = None
            if line.startswith("@@"):
                try:
                    event = json.loads(line[2:])
                except ValueError:
                    event = None
            if isinstance(event, dict) and "battle" in event:
                with self.lock:
                    owner, answers = self.waiting.get(str(event["battle"]), (None, None))
                if owner is service:
                    if event.get("event") == "battle":
                        ok = bool(event.get("ok"))
                        answers.put(("end", Ran(ok, [*full, *(event.get("tail") or [])], 0 if ok else 1)))
                    elif event.get("event") == "progress":
                        answers.put(("progress", event.get("progress")))
                continue
            say(line.rstrip("\n"))
            if line.strip():
                tail.append(line.strip())
            if says_full(line):
                full = [line.strip()]  # the encoder's words: its battle only says that it failed
        ended = Ran(False, [*full, *tail] or ["The Enhanced sound stopped."], service.wait())
        with self.lock:
            self.finished.add(service)
            if self.service is service:
                self.service = None
            lost = [answers for owner, answers in self.waiting.values() if owner is service]
        for answers in lost:
            answers.put(("end", ended))

    def _end_when_idle(self, service):
        with self.lock:
            if self.waiting or self.service is not service:
                return
            self.service = None
        try:
            service.stdin.close()
        except OSError:
            pass

    def _hand_over(self, sublevel, session):
        """One battle through the service: (its Ran, the service)."""
        answers = queue.Queue()
        with self.lock:
            service = self._service()
            self.waiting[sublevel] = (service, answers)
            try:
                service.stdin.write(json.dumps({"battle": sublevel, "session": str(session) if session else None}) + "\n")
                service.stdin.flush()
            except (OSError, ValueError):
                pass  # it ended meanwhile: its reader hands this battle its end
        item = getattr(STEP, "item", None)
        try:
            while True:
                kind, value = answers.get()
                if kind == "end":
                    return value, service
                try:
                    part = min(max(float(value), 0.), 1.)
                except (TypeError, ValueError):
                    continue
                if item:
                    emit("step", key=item[0], label=item[2], phase=item[1], weight=item[3], status="running",
                         progress=round(part, 3))
        finally:
            with self.lock:
                if self.waiting.get(sublevel, (None, None))[1] is answers:
                    del self.waiting[sublevel]
                if not self.waiting and self.service is service:
                    self.idle = threading.Timer(self.IDLE, self._end_when_idle, (service,))
                    self.idle.daemon = True
                    self.idle.start()

    def run(self, sublevel, *extra):
        """One battle's Enhanced sound (extra: its --stream-session), a Ran."""
        self.plan_streams()
        session = extra[extra.index("--stream-session") + 1] if "--stream-session" in extra else None
        result = None
        for _ in range(3):
            result, service = self._hand_over(sublevel, session)
            if result or not out_of_memory(result):
                break
            with self.lock:
                if self.halved is not service:
                    self.halved = service
                    self.share = min(4, self.share * 2)
                retire = self.service is service
                if retire:
                    self.service = None
            if retire:
                try:
                    service.stdin.close()
                except OSError:
                    pass
            # The old service ends its other battles first: two never hold memory at once.
            service.wait()
            say(f"[{sublevel}] Enhanced sound ran out of memory: trying again with less at once")
        return result


def out_of_memory(result):
    """Whether a failed tool run looks like the system ended it for memory."""
    if (getattr(result, "returncode", None) or 0) < 0:
        return True
    return any(word in line for line in getattr(result, "tail", ()) or ()
               for word in ("BrokenProcessPool", "MemoryError", "Cannot allocate memory", "terminated abruptly"))


def clear_stream_sessions(root):
    """Removes the stream sessions (.locks/streams-*) a stopped preparation left behind."""
    locks = root / ".locks"
    if locks.is_dir():
        for path in locks.iterdir():
            if path.name.startswith("streams-") and path.is_dir():
                rmtree(path, ignore_errors=True)


def stream_session(root):
    """A stream session's folder: under the content folder's own .locks, never the system's
    temporary folder, which is memory on many Linux systems."""
    locks = root / ".locks"
    locks.mkdir(parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(prefix="streams-", dir=locks)


def plan(jobs, maps=None, locals_of=None, sublevels=None, add_on_maps=None, *, stream_session=None):
    """The steps (see step()), in the order the progress list shows them;
    run_steps schedules them by their needs. add_on_maps: the add-ons' own
    maps' ids (the run's, RUN.maps, by default)."""
    steps = [step("catalog", "core", "Reading the galaxy map", 2, True, lambda: run_tool("zero_shell.py", "--catalog"))]
    maps = catalog() if maps is None else maps
    locals_of = mission_sides() if locals_of is None else locals_of
    sublevels = mission_sublevels(maps, locals_of) if sublevels is None else sublevels
    add_on_maps = set(RUN.maps if add_on_maps is None else add_on_maps)
    sides = []
    battles = []
    for entry in maps:
        teams = map_sides(entry, locals_of)
        battles.append((entry["id"], entry.get("name") or entry["id"], teams))
        sides += [team for team in teams if team not in sides]
    for side in sides:
        # An army only add-on maps field is theirs: they go without it.
        fielding = [map_id for map_id, _, teams in battles if side in teams]
        steps.append(step(f"side:{side}", "core", f"{SIDE_NAMES.get(side, side.upper())} units", 3, True,
                          lambda side=side: run_tool("extract.py", "--only", "side", "--side", side, prefix=f"[{side}] "),
                          after=("catalog",), maps=fielding if fielding and set(fielding) <= add_on_maps else ()))
    if maps:
        steps += [
            step("common", "core", "What every side shares", 3, True, lambda: run_tool("extract.py", "--only", "common", prefix="[common] "),
                 after=("side:",)),
            step("shell", "core", "Building the menus", 5, True, lambda: run_tool("zero_shell.py", "--common", "--audio", "--catalog"),
                 after=("common",)),
        ]
    for map_id, name, teams in battles:
        side_args = [arg for team in teams for arg in ("--side", team)]
        steps.append(step(f"map:{map_id}", "core", name.title(), 4 + len(teams), True,
                          lambda map_id=map_id, side_args=side_args: run_tool("extract.py", map_id, *side_args, "--skip-shared",
                                                                              prefix=f"[{map_id}] "),
                          after=("catalog",), maps=(map_id,) if map_id in add_on_maps else ()))
    # After the armies too: one only add-on maps field that fails leaves
    # them out, which these must know. After the menus: both write shell.json,
    # and this one keeps the music it finds there.
    if maps:
        steps.append(step("catalog-update", "core", "Marking the maps ready", 1, True, lambda: run_tool("zero_shell.py", "--catalog"),
                          after=("map:", "side:", "shell")))
    steps += [
        # The effects the maps' placed objects carry: Theed's fountains,
        # steam vents, torches, smoke, mist (docs/environment-effects.md),
        # for every map extracted.
        step("environment", "core", "Fountains, steam and fires", 1, bool(maps),
             lambda: environment([entry["id"] for entry in maps if (PUBLIC / "maps" / entry["id"] / "map.json").exists()], add_on_maps),
             after=("map:", "side:")),
        step("hud", "core", "Sharpening the HUD", 2, has_modules("PIL"),
             lambda: run_tool("upscale_hud.py", "--common", PUBLIC / "common"), after=("shell",)),
    ]
    enhanced = has_modules("numpy", "scipy", "soundfile", "soxr") and ffmpeg_ok()
    # An era's battles share their voice-over, made once by whichever reaches a segment first
    # (tools/enhance_audio.py locks each segment, and a job moves on past one another is making).
    # The shared streams' treatments are decided in the plan's order before any starts
    # (SoundStage.plan_streams), so the battles run side by side from the start, as the memory
    # and cores allow, instead of each era waiting for its first battle.
    stream_args = ("--stream-session", stream_session) if stream_session else ()
    order = [sublevel for map_id, _, _ in battles for sublevel in sublevels.get(map_id, [])]
    sound = SoundStage(jobs, order, stream_session)
    for map_id, _, _ in battles:
        add_on = map_id in add_on_maps
        for sublevel in sublevels.get(map_id, []):
            after = ["catalog-update"]
            steps.append(step(f"audio:{sublevel}", "extra", f"Enhancing sound: {sublevel}", 6, enhanced,
                              lambda sublevel=sublevel, map_id=map_id: LEFT_OUT if RUN.out(map_id)
                              else sound.run(sublevel, *stream_args),
                              after=after, cores=sound_step_cores(jobs), maps=(map_id,) if add_on else (),
                              group=("sound", sound.at_once)))
    # Every pack's textures, the core steps having left them for it (textures_later): an encoder per core,
    # beside the sound steps once the game is playable.
    steps.append(step("textures", "extra", "Compressing textures", 8, ktx_ok(), lambda: run_tool("ktx2.py", "--jobs", jobs),
                      after=("map:", "side:", "common", "shell", "environment", "hud"), cores=audio_jobs(jobs)))
    return steps, bool(maps)


def textures_later(args):
    """Whether the core steps leave the KTX2 copies to the textures step: when it runs in this preparation
    (an encoder is there and the run goes past the core). The copies are optional (the game loads the PNGs
    without them) and were most of a map step's time: the game is playable that much sooner."""
    return ktx_ok() and not args.core_only


def environment(maps, add_on_maps=()):
    """The environment step: the game's maps' effects in one run, then each
    add-on map's by itself, whose failure leaves only its effects out."""
    stock = [map_id for map_id in maps if map_id not in add_on_maps]
    ok = run_tool("zero_environment.py", *stock) if stock else Ran(True)
    for map_id in (map_id for map_id in maps if map_id in add_on_maps):
        ran = run_tool("zero_environment.py", map_id, prefix=f"[{map_id}] ")
        if not ran:
            RUN.note(map_id, "effects", "environment", why(ran))
    return ok


BATCHED = ("side", "map")


def batch_of(key):
    """The kind of extraction a step is (several run side by side, as
    memory allows), or None."""
    prefix = key.split(":", 1)[0]
    return prefix if ":" in key and prefix in BATCHED else None


def satisfied(dep, unfinished):
    """Whether a dependency (a key, or a prefix ending in ":" for every
    step of a kind) has no unfinished step; a step not in the plan at all
    holds nothing up."""
    if dep.endswith(":"):
        return not any(key.startswith(dep) for key in unfinished)
    return dep not in unfinished


def in_step(item):
    """item's action, run with STEP naming item for the tools it runs."""
    def run():
        STEP.item = item
        try:
            return item[5]()
        finally:
            STEP.item = None
    return run


def run_steps(steps, jobs, finish, workers=None, *, require_success=False, stop_when_full=False):
    """Runs the steps as their needs and the cores allow: a step starts
    once every step it is after has finished (done or failed), while the
    cores it keeps busy fit in jobs, and never more extractions at once than
    memory allows (workers, by default extraction_workers). Ready steps start in
    plan order. finish(step, ok, started) is called for each as it ends.
    With require_success, failed prerequisites also fail their consumers
    without invoking them. Other steps can still finish and be saved.
    With stop_when_full, no step starts once one failed for want of room on the
    drive (every other one would fail too): the running ones end, then the run
    stops with that error. finish may return the result it came to itself."""
    zero_memory.give_back()  # the planning's garbage, before the steps plan with what is free
    pending = list(steps)
    unfinished = {item[0] for item in pending}
    failed = set()
    running = {}
    full = False
    with ThreadPoolExecutor(max_workers=max(2, jobs * 2)) as pool:
        while pending or running:
            used = sum(needs(item)["cores"] for item, _ in running.values())
            extractions = sum(1 for item, _ in running.values() if batch_of(item[0]))
            limit = extraction_workers(jobs, running=extractions) if workers is None else workers
            # Twice the equal split: an extraction spends part of its time in Python, so encoders a little
            # over the cores keep them busy (one each left a third of them idle).
            TEXTURE_SHARE[0] = max(2, 2 * jobs // max(1, limit))
            skipped = False
            for item in list(pending):
                key, phase, label, weight, *_ = item
                extra = needs(item)
                if not all(satisfied(dep, unfinished) for dep in extra["after"]):
                    continue
                if require_success and any(not satisfied(dep, failed) for dep in extra["after"]):
                    pending.remove(item)
                    unfinished.discard(key)
                    failed.add(key)
                    skipped = True
                    finish(item, Ran(False, ["Skipped after a required step failed."]), time.time())
                    continue
                if running and used + extra["cores"] > jobs:
                    continue
                if batch_of(key) and extractions >= limit:
                    continue
                group = extra.get("group")
                if group and running and sum(1 for other, _ in running.values()
                                             if (needs(other).get("group") or (None,))[0] == group[0]) >= group[1]():
                    continue
                pending.remove(item)
                used += extra["cores"]
                extractions += 1 if batch_of(key) else 0
                emit("step", key=key, label=label, phase=phase, weight=weight, status="start", parallel=len(running) + 1)
                running[pool.submit(in_step(item))] = (item, time.time())
            if not running and skipped:
                # A dependent earlier in the list may now be ready to skip as well.
                continue
            if not running:
                # Nothing can start: a need no step of the plan meets. Run
                # the first anyway rather than stop.
                item = pending.pop(0)
                emit("step", key=item[0], label=item[2], phase=item[1], weight=item[3], status="start", parallel=1)
                running[pool.submit(in_step(item))] = (item, time.time())
            done, _ = wait(running, return_when=FIRST_COMPLETED)
            for future in done:
                item, began = running.pop(future)
                try:
                    ok = future.result()
                except Exception as error:  # noqa: BLE001 - reported, the rest go on
                    say(f"[{item[0]}] {error}")
                    ok = Ran(False, [str(error)])
                unfinished.discard(item[0])
                if not ok:
                    failed.add(item[0])
                told = finish(item, ok, began)
                full = full or stop_when_full and (drive_full(ok) or isinstance(told, Ran) and drive_full(told))
            if full:
                pending.clear()
    if full:
        raise OSError(errno.ENOSPC, "No space left on device", str(PUBLIC))


ANNOUNCED = []


def announce_playable(state):
    """The game can start once the menus, what the sides share, and at least
    one map are in (the sides come before common). Announced once a run."""
    if ANNOUNCED:
        return
    if all(state.done(key) for key in ("shell", "common")) and any(key.startswith("map:") for key in state.data["done"]):
        ANNOUNCED.append(True)
        emit("playable")


class HandoverUnconfirmed(OSError):
    """The handed file could not be identified."""


def client_lock_requested():
    return zero_family.is_swbf2() and os.environ.get("BFE_PREPARE_LOCK") == "stdin"


def client_holds_initial_lock(path):
    """Confirm the older client's marker-only handover without taking a writer lock."""
    if not client_lock_requested() or not os.path.samestat(path.lstat(), os.fstat(0)):
        return False
    # A separate reader can share an unlocked file, but cannot share the client's
    # exclusive lock. Closing the reader releases a successful shared lock.
    with path.open("rb") as reader:
        if os.name == "nt":
            import ctypes
            import msvcrt
            from ctypes import wintypes
            class Overlapped(ctypes.Structure):
                _fields_ = [("internal", ctypes.c_size_t), ("internal_high", ctypes.c_size_t),
                            ("offset", wintypes.DWORD), ("offset_high", wintypes.DWORD),
                            ("event", wintypes.HANDLE)]
            kernel = ctypes.WinDLL("kernel32", use_last_error=True)
            handle = wintypes.HANDLE(msvcrt.get_osfhandle(reader.fileno()))
            # LOCKFILE_FAIL_IMMEDIATELY, shared, byte zero.
            if not kernel.LockFileEx(handle, 1, 0, 1, 0, ctypes.byref(Overlapped())):
                error = ctypes.get_last_error()
                if error == 33:  # ERROR_LOCK_VIOLATION
                    return True
                raise ctypes.WinError(error)
        else:
            import fcntl
            try:
                fcntl.flock(reader, fcntl.LOCK_SH | fcntl.LOCK_NB)
            except BlockingIOError:
                return True
    return False


def hold_lock(path, *, create=True):
    """Take the named preparation lock or adopt the 2005 client's handed lock."""
    swbf2 = zero_family.is_swbf2()
    handle = open(path, "a+b" if create else "r+b")
    try:
        if os.name == "nt":
            import msvcrt
            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
            if swbf2:
                handle.seek(1)
                msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError as error:
        # Closing also releases byte 0 if byte 1 was busy.
        handle.close()
        if not create and error.errno not in (errno.EACCES, errno.EAGAIN, errno.EWOULDBLOCK):
            raise
        if not client_lock_requested():
            return None
        handle = handed_lock(path)
    if handle is not None and client_lock_requested():
        # Keep the private, non-inheritable handle. Even a helper launched
        # outside run_tool (for example a display server) must get plain stdin.
        try:
            with open(os.devnull, "rb") as null:
                os.dup2(null.fileno(), 0)
        except OSError:
            handle.close()
            raise
    return handle


def existing_writer(path):
    """Probe the existing lock after a read error inside an identified 2005 tree."""
    try:
        handle = hold_lock(path, create=False)
    except OSError:
        return False
    if handle is None:
        return True
    handle.close()
    return False


def handed_lock(path):
    """Unix shares a locked open file description. Windows assigns byte 1 to
    this writer while the client keeps byte 0. Either excludes another writer."""
    handle = open(path, "r+b")
    try:
        named, given = os.fstat(handle.fileno()), os.fstat(0)
        if not named.st_ino or not given.st_ino:
            raise ValueError("the lock or standard input has no file identity")
    except (OSError, ValueError) as error:
        handle.close()
        raise HandoverUnconfirmed(f"standard input cannot be identified: {error}") from error
    if not os.path.samestat(named, given):
        handle.close()
        return None
    try:
        if os.name == "nt":
            import msvcrt
            handle.seek(1)
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            handle.close()
            handle = os.fdopen(os.dup(0), "rb")
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        handle.close()
        return None
    return handle


def missing_step_outputs(key, root=None):
    """Whether a 2004 step marked done in .prepare.json is missing its core output files on disk."""
    base = PUBLIC if root is None else Path(root)
    if key in ("catalog", "catalog-update", "shell"):
        try:
            data = json.loads((base / "common" / "shell" / "shell.json").read_text(encoding="utf-8"))
            return not isinstance(data, dict) or not data.get("maps")
        except (OSError, ValueError):
            return True
    if key == "common":
        try:
            data = json.loads((base / "common" / "common.json").read_text(encoding="utf-8"))
            return not isinstance(data, dict)
        except (OSError, ValueError):
            return True
    if key.startswith("side:"):
        try:
            return not json.loads((base / "sides" / key[5:] / "units.json").read_text(encoding="utf-8")).get("units")
        except (OSError, ValueError):
            return True
    if key.startswith("map:"):
        map_dir = base / "maps" / key[4:]
        try:
            return not ((map_dir / "map.json").stat().st_size > 0 and (map_dir / "geom.bin").stat().st_size > 0)
        except OSError:
            return True
    if key.startswith("audio:"):
        manifest = base / "audio" / "enhanced" / key[6:] / "manifest.json"
        try:
            return not (manifest.is_file() and manifest.stat().st_size > 0)
        except OSError:
            return True
    return False


def stale_side(key):
    """A side step that finished with no unit to show for it runs again:
    every side fields some, and SIDE\\des.lvl (the Tusken Raiders and the
    Jawas) came out empty before tools/extract.py read the classes a side's
    archive defines whatever their names."""
    return key.startswith("side:") and missing_step_outputs(key)


def plan_counts(report):
    """How much a run would prepare, for the desktop app's estimate: the
    maps (the game's and the add-ons' that aren't left out), the armies
    they field and their battles' sound sub-levels."""
    from prepare_check import only_add_ons
    from zero_shell import archives, instant_action_table, map_catalog
    excluded = {entry["id"] for add_on in report["addOns"] for entry in add_on["maps"] if entry["problems"]}
    with only_add_ons(GAME, [add_on["name"] for add_on in report["addOns"] if not add_on["problems"]]):
        table = instant_action_table(archives(GAME)["shell"].read_bytes(), GAME)
        maps = [entry for entry in map_catalog(table, missions(GAME), zero_addon.localization(GAME), {}, {}, {})
                if entry["id"] not in excluded]
        locals_of = mission_sides()
        sublevels = mission_sublevels(maps, locals_of)
    sides = {side for entry in maps for side in map_sides(entry, locals_of)}
    return {"maps": len(maps), "sides": len(sides), "sublevels": sum(len(found) for found in sublevels.values())}


def check_install(jobs):
    """--check: the installation's check (tools/prepare_check.py), with the
    size of the work (plan_counts), the extractions that would run side
    by side (extraction_workers) and the computer's memory: the desktop app
    finishes everything before the menus on a small one."""
    from prepare_check import check
    report = check(GAME)
    if report["ok"] and "counts" not in report:
        try:
            report["counts"] = plan_counts(report)
        except Exception as error:  # noqa: BLE001 - the estimate is optional
            say(f"counting the work: {error}")
    report["workers"] = extraction_workers(jobs)
    report["memory"] = zero_memory.installed()
    return report


def check_add_ons():
    """Every run's look at the add-ons (tools/prepare_check.py), before
    anything reads them: one whose own files can't be read is left out
    whole (BFE_SKIP_ADDONS, for this process and every tool it runs), and
    RUN learns the rest's maps. Returns the report and the add-ons left out
    whole."""
    from prepare_check import add_on_report
    from zero_shell import archives, ia_maps
    try:
        stock = ia_maps(archives(GAME)["shell"].read_bytes())
    except (OSError, ValueError, KeyError, IndexError, struct.error):
        stock = []
    report = add_on_report(GAME, stock)
    skipped = sorted({add_on["name"] for add_on in report if add_on["problems"]} | SKIPPED_BEFORE)
    os.environ["BFE_SKIP_ADDONS"] = ",".join(skipped)
    RUN.maps = {entry["id"]: (add_on["folder"], entry["name"]) for add_on in report if not add_on["problems"] for entry in add_on["maps"]}
    return report, skipped


def leave_out_checked(report, state):
    """What the add-on check found, recorded: the add-ons left out whole,
    and the maps that need a file nobody has, left out by themselves."""
    for add_on in report:
        if add_on["problems"]:
            RUN.record(add_on["folder"], None, add_on["folder"], "add-on", "check", add_on["problems"][0]["message"])
            continue
        for entry in add_on["maps"]:
            if entry["problems"]:
                RUN.leave_out(entry["id"], "check", " ".join(found["message"] for found in entry["problems"][:2]), state)


def damaged_sound_maps(damaged, game):
    banks = mission_sublevels(catalog(), mission_sides(game=game), game=game)
    return [map_id for map_id, names in banks.items() if None in damaged or damaged.intersection(names)]


# The sound upkeep a preparation ends with: each scope's label and its weight in the plan (the Enhanced
# sound's verification asks after every prepared sound file: about as long as a small map's step).
SOUND_UPKEEP = {"manifests": ("Updating battle sound manifests", 1), "enhanced": ("Verifying Enhanced Sound", 3)}


def sound_upkeep(args, *, coming=False):
    """The sound upkeep steps `maintain_sound` can run, in its order: the 2004 game's battle sound manifests
    where it has prepared sound, and the Enhanced sound's verification where there is Enhanced sound to
    verify. `coming`: asked for a plan, before the steps that make the sound have run, so both count as
    there. A plan lists them from its start, or the time left would not count them until they begin."""
    audio = PUBLIC / "audio"
    scopes = []
    if not zero_family.is_swbf2() and (coming or (audio.is_dir() and ((audio / "index.json").is_file()
                                                                   or (PUBLIC / ".prepare.json").is_file()))):
        scopes.append("manifests")
    enhanced = audio / "enhanced"
    if not args.no_enhanced_sound and (coming or (enhanced.is_dir() and os.access(enhanced, os.W_OK))):
        scopes.append("enhanced")
    return scopes


def planned_sound_upkeep(args, steps):
    """The plan's rows for the sound upkeep a whole preparation ends with (none for a run of the core alone,
    which leaves it to a later run): the Enhanced sound's verification where this run can make Enhanced
    sound (a sound step it has the tools for) or the folder already has some."""
    if args.core_only:
        return []
    making = any(item[0].startswith("audio:") and item[4] for item in steps)
    scopes = [scope for scope in sound_upkeep(args, coming=True)
              if scope != "enhanced" or making or scope in sound_upkeep(args)]
    return [dict(key="sound:" + scope, phase="extra", label=SOUND_UPKEEP[scope][0], weight=SOUND_UPKEEP[scope][1],
                 available=True) for scope in scopes]


def maintain_sound(args, *, locked=False, planned=()):
    """Run optional preparation steps for changed sound files. A clean folder needs only stat calls and a read of
    its sound manifests (about 8 MB), whose contents the record holds. `planned`: the upkeep rows this run's
    plan listed (`planned_sound_upkeep`); one with nothing to do is told done as kept, so no planned step
    is left waiting."""
    told = set()
    try:
        upkeep_sound(args, locked, told)
    finally:
        for row in planned:
            if row["key"] not in told:
                emit("step", key=row["key"], label=row["label"], phase="extra", weight=row["weight"], status="done",
                     cached=True)


def upkeep_sound(args, locked, told):
    import zero_sound_health as health
    from zero_paths import child
    from zero_sound_upgrade import prepared_game, refresh_prepared

    audio = PUBLIC / "audio"
    scopes = [(scope, SOUND_UPKEEP[scope][0]) for scope in sound_upkeep(args)]
    if not scopes or not os.access(PUBLIC, os.W_OK) or not os.access(audio, os.W_OK):
        return
    def inputs(scope, digests=True):
        files = health.inputs(audio, enhanced=scope == "enhanced", digests=digests)
        if scope == "manifests":
            game = prepared_game()
            core = child(game, "core.lvl")
            files["@installation"] = [str(game), health.stamp(core) if core else None]
            if core:
                files["@missionFiles"] = {str(p): health.stamp(p) for p, _ in zero_addon.mission_files(game)}
            files["@prepared"] = health.stamp(PUBLIC / ".prepare.json")
            files["@indexRebuild"] = health.stamp(audio / ".index-rebuild")
            if saved.get("blockedManifests"):
                files["@repairArchives"] = health.archive_inputs(game)
        return files
    lock = None
    try:
        saved = health.load(PUBLIC)
        # A record written before content digests: where nothing changed since it by size and time and every
        # manifest still reads, it takes the digests without the whole step; a manifest that no longer reads (or
        # anything else that changed) runs the step, which repairs it.
        if (any(scope == "manifests" for scope, _ in scopes) and health.uses_stamps(saved.get("manifests"))
                and saved["manifests"] == inputs("manifests", digests=False) and health.manifests_read(audio)):
            saved["manifests"] = inputs("manifests")
            if health.can_record(PUBLIC):
                health.save(PUBLIC, saved)
        pending = [(scope, label) for scope, label in scopes
                   if (saved.get(scope) != inputs(scope)
                       or health.retry_due(saved, audio, preparing=locked, key="retry" + scope.title()))]
        if not pending:
            return
        if not locked and zero_family.is_swbf2():
            from zero_outputs2 import destination_origin
            lock = hold_lock(PUBLIC / ".prepare.lock")
            if lock is None or destination_origin(PUBLIC) != "dedicated":
                return
        can_save = health.can_record(PUBLIC) and saved.readable
        index_only = not can_save and not locked
        if index_only:
            say("Startup can restore the original battle index. Audio verification will run during preparation.")
            pending = [(scope, label) for scope, label in pending if scope == "manifests"]
            if not pending:
                return
        if not locked:
            if not zero_family.is_swbf2():
                lock = hold_lock(PUBLIC / ".prepare.lock")
                if lock is None:
                    return
                health.clean_original_temporaries(audio)
            health.clean_temporaries(audio / "enhanced")
        for scope, label in pending:
            key = "sound:" + scope
            weight = SOUND_UPKEEP[scope][1]
            emit("step", key=key, label=label, phase="extra", weight=weight, status="start")
            retry_reason = None
            blocked = {}
            try:
                if scope == "manifests":
                    damaged = set()
                    refresh_prepared(locked=True, damaged=damaged, index_only=index_only)
                    ok = True
                    if damaged:
                        game = prepared_game()
                        install = install_root(game)
                        env = dict(os.environ, BFE_GAME_DIR=str(install), BFE_SOUND_REPAIR="1")
                        unchanged = saved.get("blockedManifests", {})
                        if unchanged and saved.get(scope) != inputs(scope):
                            unchanged = {}
                        jobs = [(name, ("extract.py", name, "--only", "audio"))
                                for name in damaged_sound_maps(damaged, game)]
                        if "shell" in damaged:
                            jobs.append(("shell", ("zero_shell.py", "--audio")))
                        for name, command in jobs:
                            if name in unchanged:
                                blocked[name] = unchanged[name]
                                ok = False
                                continue
                            result = run_tool(*command, env=env)
                            if not result:
                                ok = False
                                if result.returncode == health.TEMPORARY_FAILURE:
                                    retry_reason = why(result)
                                else:
                                    blocked[name] = why(result)
                else:
                    ok = (has_modules("numpy", "scipy", "soundfile", "soxr") and ffmpeg_ok()
                          and run_tool("enhance_audio.py", "--repair-streams"))
            except Exception as error:  # Optional sound must never prevent the player from starting a battle.
                say(f"{label}: {error}")
                ok = False
                if health.retryable_io(error):
                    retry_reason = error
                elif scope == "manifests":
                    blocked["@index"] = str(error)
            saved = health.load(PUBLIC)  # The encoder records each stream's verdict.
            if scope == "manifests":
                if blocked:
                    saved["blockedManifests"] = blocked
                else:
                    saved.pop("blockedManifests", None)
                if retry_reason:
                    saved["retryManifests"] = health.retry_later(audio, retry_reason)
                else:
                    saved.pop("retryManifests", None)
            saved[scope + "Status"] = "done" if ok else "failed"
            if can_save:
                saved[scope] = inputs(scope)
                health.save(PUBLIC, saved)
            emit("step", key=key, label=label, phase="extra", weight=weight, status=saved[scope + "Status"])
            told.add(key)
    except OSError as error:
        say(f"Sound maintenance deferred: {error}")
    finally:
        if lock is not None:
            lock.close()


def deferring_extras():
    """The desktop app asked for the core only, finished as complete (PLAY NOW): the optional steps
    wait for a later run."""
    return os.environ.get("BFE_DEFER_EXTRAS") == "1"


def follow_client():
    """BFE_CLIENT_PID: a thread ends this run and every tool it started once the program that asked for it
    is gone. The program stops its tools itself when it closes; one that crashed or was ended cannot."""
    try:
        client = int(os.environ.pop("BFE_CLIENT_PID", ""))
    except ValueError:
        return
    follow = follow_client_on_windows(client) if os.name == "nt" else follow_client_on_unix(client)
    if follow:
        threading.Thread(target=follow, daemon=True).start()


def follow_client_on_unix(client):
    """The parent changes when it ends. Started through another program, the process itself is looked for."""
    child = os.getppid() == client

    def there():
        if child:
            return os.getppid() == client
        try:
            os.kill(client, 0)
        except ProcessLookupError:
            return False
        except OSError:
            pass
        return True

    def follow():
        while there():
            time.sleep(0.5)
        # As the program stops its tools: their process group, which it makes for them.
        if os.getpgrp() == os.getpid():
            os.killpg(os.getpid(), signal.SIGTERM)
        os.kill(os.getpid(), signal.SIGKILL)
    return follow


def follow_client_on_windows(client):
    """A job holds this process and every one it starts from now on, and ends them together."""
    import ctypes
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    handle, number = ctypes.c_void_p, ctypes.c_uint32
    for name, result, arguments in (("OpenProcess", handle, [number, ctypes.c_int, number]),
                                    ("CreateJobObjectW", handle, [handle, ctypes.c_wchar_p]),
                                    ("AssignProcessToJobObject", ctypes.c_int, [handle, handle]),
                                    ("GetCurrentProcess", handle, []),
                                    ("WaitForSingleObject", number, [handle, number]),
                                    ("TerminateJobObject", ctypes.c_int, [handle, number])):
        call = getattr(kernel, name)
        call.restype, call.argtypes = result, arguments
    process = kernel.OpenProcess(0x00100000, 0, client)  # SYNCHRONIZE
    if not process and ctypes.get_last_error() != 87:  # ERROR_INVALID_PARAMETER: gone already
        return None
    job = kernel.CreateJobObjectW(None, None)
    held = job and kernel.AssignProcessToJobObject(job, kernel.GetCurrentProcess())

    def follow():
        if process and kernel.WaitForSingleObject(process, 0xFFFFFFFF) != 0:  # INFINITE; not WAIT_OBJECT_0: no answer
            return
        if held:
            kernel.TerminateJobObject(job, 1)
        os._exit(1)
    return follow


def lower_priority():
    """BFE_LOW_PRIORITY=1: this process and every tool it starts run below normal priority."""
    if os.environ.get("BFE_LOW_PRIORITY") != "1":
        return
    try:
        if sys.platform == "win32":
            import ctypes
            BELOW_NORMAL_PRIORITY_CLASS = 0x4000
            kernel = ctypes.windll.kernel32
            # A process handle is pointer-wide: without these types ctypes passes the pseudo handle
            # as a 32-bit int and the call fails without a word.
            kernel.GetCurrentProcess.restype = ctypes.c_void_p
            kernel.SetPriorityClass.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
            kernel.SetPriorityClass.restype = ctypes.c_int
            if not kernel.SetPriorityClass(kernel.GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS):
                say(f"lower priority: not set ({ctypes.GetLastError()})")
        else:
            os.nice(10)
    except (OSError, AttributeError, ValueError):
        pass


def drive_kind(path):
    """The kind of drive `path` is on, where the system says cheaply: "SSD" or "HDD" on Linux (the
    block device's rotational flag), the drive type on Windows ("fixed", "removable", "network"),
    else None."""
    try:
        if sys.platform == "win32":
            import ctypes
            root = os.path.splitdrive(plain(os.path.abspath(path)))[0] + "\\"
            kinds = {2: "removable", 3: "fixed", 4: "network", 5: "optical", 6: "RAM disk"}
            return kinds.get(ctypes.windll.kernel32.GetDriveTypeW(ctypes.c_wchar_p(root)))
        if sys.platform.startswith("linux"):
            device = os.stat(path).st_dev
            base = Path(f"/sys/dev/block/{os.major(device)}:{os.minor(device)}")
            for folder in (base, base.resolve().parent):
                flag = folder / "queue" / "rotational"
                if flag.is_file():
                    return "HDD" if flag.read_text(encoding="utf-8").strip() == "1" else "SSD"
    except (OSError, AttributeError, ValueError):
        pass
    return None


def describe_computer():
    """One line on the computer for a stranger's prepare.log: system and its version, cores,
    memory, free disk where the output goes and the drive's kind. Nothing personal."""
    import platform
    gb = 1024 ** 3
    parts = [f"{platform.system()} {platform.release()} ({platform.version()}, {platform.machine()})",
             f"Python {platform.python_version()}", f"{os.cpu_count() or '?'} cores"]
    try:
        total, free = zero_memory.memory()
    except Exception:  # noqa: BLE001 - a description must never stop the run
        total, free = None, None
    if total:
        parts.append(f"memory {total / gb:.1f} GB" + (f", {free / gb:.1f} GB free" if free else ""))
    folder = PUBLIC
    while not folder.exists() and folder.parent != folder:
        folder = folder.parent
    try:
        parts.append(f"disk {shutil.disk_usage(folder).free / gb:.1f} GB free")
    except OSError:
        pass
    kind = drive_kind(folder)
    if kind:
        parts.append(f"drive {kind}")
    return "computer: " + ", ".join(parts)


def main():
    # Preparation already parallelizes across processes. A second thread pool per
    # worker can exhaust Windows commit just importing NumPy and SciPy. Set the
    # defaults before either game's tools, prewarm or sound service start.
    for name in ("OPENBLAS_NUM_THREADS", "OMP_NUM_THREADS", "MKL_NUM_THREADS", "NUMEXPR_NUM_THREADS"):
        os.environ.setdefault(name, "1")
    follow_client()
    lower_priority()
    try:
        say(describe_computer())
    except Exception as error:  # noqa: BLE001 - a description must never stop the run
        say(f"computer: not described ({error})")
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 2)
    parser.add_argument("--core-only", action="store_true", help="stop once the game is playable")
    parser.add_argument("--no-enhanced-sound", action="store_true", help="leave the Enhanced sound (the audio steps) out")
    parser.add_argument("--check", action="store_true", help="check the installation without writing any files")
    parser.add_argument("--maintain-sound", action="store_true", help="update prepared sound if its files changed")
    parser.add_argument("--additions", action="store_true",
                        help="add to prepared content the files added since it was prepared that one quick tool makes")
    parser.add_argument("--mod", action="store_true",
                        help="prepare a mod's add-on maps (BFE_MOD_ADDONS) into its own folder (tools/zero_mod1.py, zero_mod2.py)")
    args = parser.parse_args()
    if deferring_extras():
        # The Enhanced sound waits with the rest of the optional work; the record says it is missing.
        args.no_enhanced_sound = True

    if args.check:
        report = check_install(args.jobs)
        emit("check", **report)
        return 0 if report["ok"] else 1
    prof = zero_family.profile()
    if args.additions:
        return add_missing(prof)
    if args.mod:
        return prepare_mod_folder(args, prof)
    if prof.id == zero_family.SWBF2:
        from zero_outputs2 import PayloadReadError, destination_origin
        try:
            origin = destination_origin(PUBLIC, client_handover=client_holds_initial_lock)
        except (OSError, ValueError) as error:
            if isinstance(error, PayloadReadError) and existing_writer(PUBLIC / ".prepare.lock"):
                emit("busy", message=f"Another preparation is already running in {plain(PUBLIC)}")
                return 3
            emit("error", message=str(error))
            return 2
    if args.maintain_sound:
        if prof.id != zero_family.SWBF2:
            maintain_sound(args)
        elif origin == "dedicated":
            try:
                maintain_sound(args)
            except ValueError as error:
                emit("error", message=str(error))
                return 2
        emit("finished", failed=[], failures=[], addOnFailures=[])
        return 0
    if not resolve(GAME, prof.side_dir).exists():
        emit("error", message=f"No {prof.title} installation at {install_dir(GAME)}")
        return 2
    # A cut archive would prepare what it holds and lose the rest without a word: stop first.
    from prepare_check import cut_archives, notes
    for note in notes(GAME):
        say(f"note: {note['message']}")
    cut = cut_archives(GAME)
    if cut:
        more = f" and {len(cut) - 1} more" if len(cut) > 1 else ""
        emit("error", message=f"Some of the game's files are cut off ({cut[0]}{more}), perhaps by a download that did not "
                              "finish. Nothing was prepared from them. Repair the game in Steam or GOG, then try again.")
        return 2
    PUBLIC.mkdir(parents=True, exist_ok=True)
    try:
        lock = hold_lock(PUBLIC / ".prepare.lock")
    except HandoverUnconfirmed as error:
        emit("error", message=f"The preparation lock handed over for {plain(PUBLIC)} could not be confirmed: {error}")
        return 2
    if lock is None:
        emit("busy", message=f"Another preparation is already running in {plain(PUBLIC)}")
        return 3
    # Each texture is encoded once a run, whichever step meets it first (tools/ktx2.py shared_copies).
    texture_copies = PUBLIC / ".locks" / "ktx2"
    os.environ["BFE_KTX2_CACHE"] = os.fspath(texture_copies)
    # Every tool a step starts is a new interpreter: the desktop app runs them without writing compiled
    # code (its own folders may not be writable), so each compiled the tools again (0.2 s a tool, 1.7 s
    # a sound worker). The run keeps it in its own folder instead, made by the first tool to need it.
    compiled = PUBLIC / ".locks" / "pycache"
    os.environ.pop("PYTHONDONTWRITEBYTECODE", None)
    os.environ["PYTHONPYCACHEPREFIX"] = os.fspath(compiled)
    try:
        if prof.id == zero_family.SWBF2:
            from zero_mission2 import prepare_opening
            try:
                return prepare_opening(args, initializing=origin == "empty")
            except (OSError, ValueError) as error:
                emit("error", message=plainly(error, f"preparing {prof.title}"))
                return 1
        from zero_sound_health import clean_original_temporaries, clean_temporaries
        clean_original_temporaries(PUBLIC / "audio")
        clean_temporaries(PUBLIC / "audio/enhanced")
        clear_stream_sessions(PUBLIC)
        if args.no_enhanced_sound:
            result = prepare_all(args)
        else:
            with stream_session(PUBLIC) as session:
                result = prepare_all(args, stream_session=session)
        return result
    finally:
        for folder in (texture_copies, compiled):
            rmtree(folder, ignore_errors=True)
        lock.close()


def actor_drawings_due():
    common = PUBLIC / "common"
    return (common / "anims.json").is_file() and (
        not all((common / name).is_file() for name in ("riders.json", "riders.bin"))
        or any(not (path.parent / "root-scales.json").is_file() for path in (PUBLIC / "sides").glob("*/units.json"))
    )


def add_missing(prof):
    """--additions: what content prepared by an earlier version lacks and one tool adds by itself, in
    seconds, with nothing else run and the preparation's record left as it is: the picture the 2004 game
    ends a battle with (tools/zero_end_picture.py), the cockpits its vehicles and turrets show in first
    person (tools/zero_cockpits.py) and, for either game, the list of the suns its maps draw in the sky
    (tools/zero_sun.py). Content that has them, or none yet, is left alone."""
    from zero_end_picture import FILE
    from zero_sun import FILE as SUNS
    if not (PUBLIC / "common" / "common.json").is_file():
        emit("finished", failed=[], failures=[], addOnFailures=[])
        return 0
    tools = []
    if prof.id != zero_family.SWBF2 and not (PUBLIC / FILE).is_file():
        if not zero_language.common_archive(GAME).is_file():
            emit("error", message=f"No {prof.title} installation at {install_dir(GAME)}")
            return 2
        tools.append("zero_end_picture.py")
    if prof.id != zero_family.SWBF2 and not (PUBLIC / "common" / "cockpits" / "cockpits.json").is_file():
        if not GAME.is_dir():
            emit("error", message=f"No {prof.title} installation at {install_dir(GAME)}")
            return 2
        tools.append("zero_cockpits.py")
    if not (PUBLIC / SUNS).is_file():
        if not GAME.is_dir():
            emit("error", message=f"No {prof.title} installation at {install_dir(GAME)}")
            return 2
        tools.append("zero_sun.py")
    actors = prof.id == zero_family.SWBF1 and actor_drawings_due()
    if tools or actors:
        lock = hold_lock(PUBLIC / ".prepare.lock")
        if lock is None:
            emit("busy", message=f"Another preparation is already running in {plain(PUBLIC)}")
            return 3
        try:
            if actors:
                from extract import add_actor_drawings
                add_actor_drawings()
            for tool in tools:
                result = run_tool(tool)
                if not result:
                    emit("error", message=why(result))
                    return 1
        finally:
            lock.close()
    emit("finished", failed=[], failures=[], addOnFailures=[])
    return 0


def prepare_mod_folder(args, prof):
    """--mod: a mod's add-on maps into the mod's own folder, beside the library and never in it
    (tools/zero_mod2.py for the 2005 game, tools/zero_mod1.py for the 2004 game)."""
    if not resolve(GAME, prof.side_dir).exists():
        emit("error", message=f"No {prof.title} installation at {install_dir(GAME)}")
        return 2
    PUBLIC.mkdir(parents=True, exist_ok=True)
    lock = hold_lock(PUBLIC / ".prepare.lock")
    if lock is None:
        emit("busy", message=f"Another preparation is already running in {plain(PUBLIC)}")
        return 3
    try:
        if prof.id == zero_family.SWBF2:
            from zero_mod2 import prepare_mod
        else:
            from zero_mod1 import prepare_mod
        try:
            return prepare_mod(args)
        except (OSError, ValueError, RuntimeError) as error:
            emit("error", message=plainly(error, "preparing the mod"))
            return 1
    finally:
        lock.close()


def upgrade_fish(state):
    """New and unfinished maps write their own fish during normal extraction."""
    from extract import write_fish
    say("Preparing fish in the water")
    for key in state.data["done"]:
        if re.fullmatch(r"map:[a-zA-Z0-9_-]+", key) and (PUBLIC / "maps" / key[4:] / "map.json").is_file():
            write_fish(key[4:])


def prepare_all(args, *, stream_session=None):
    """The run itself, the output folder locked."""
    say(zero_language.found(GAME)["message"])
    # The add-ons first: what reads them must not see one left out whole.
    RUN.reset()
    ANNOUNCED.clear()
    report, skipped_add_ons = check_add_ons()
    state = State(PUBLIC / ".prepare.json", skipped=skipped_add_ons)
    # Before the first receipt write, so an interrupted upgrade retries.
    if state.upgrade_fish:
        upgrade_fish(state)
    if actor_drawings_due():
        from extract import add_actor_drawings
        add_actor_drawings()
    from zero_sound_upgrade import refresh_prepared
    damaged = set()
    try:
        refresh_prepared(locked=True, damaged=damaged)
    except (OSError, ValueError, TypeError, KeyError) as error:
        say(f"Sound index maintenance deferred: {error}")
    if damaged:
        for map_id in damaged_sound_maps(damaged, GAME):
            state.unmark(f"map:{map_id}")
        if "shell" in damaged:
            state.unmark("shell")
    leave_out_checked(report, state)
    # The core steps leave the KTX2 copies to the textures step (textures_later), which must then run again
    # whenever one of them does (a map prepared this time, an add-on's army).
    later = textures_later(args)
    os.environ["BFE_TEXTURES_LATER"] = "1" if later else "0"
    writing = []
    failed = []
    failures = []
    skipped = []
    off = []

    verify_outputs = os.environ.get("BFE_VERIFY_OUTPUTS") == "1"
    def needs_output_repair(key):
        return missing_step_outputs(key) if verify_outputs else stale_side(key)

    # The catalog decides which maps there are, so the plan is made again
    # after it runs; finished steps are skipped either way.
    steps, _ = plan(args.jobs, stream_session=stream_session)
    for attempt in range(2):
        if attempt:
            steps, has_maps = plan(args.jobs, stream_session=stream_session)
            if not has_maps:
                emit("error", message="The game's map catalog could not be read.")
                return 1
            # A map or army prepared this time (one that failed before, or
            # an add-on's), or a map left out, changes what the catalog marks
            # ready and which maps have effects: those run again.
            extracting = [item for item in steps if item[0].startswith(("map:", "side:")) and item[4]
                          and (not state.done(item[0]) or needs_output_repair(item[0])) and not left_out(item)]
            if extracting or RUN.changed:
                for key in ("catalog-update", "environment"):
                    state.unmark(key)
        # The plan itself says which steps an earlier run left done: a run that continues or updates
        # a library would else show every step as still to do until the catalog step has run. The
        # steps a later decision of this run can send round again are left unsaid.
        def planned_status(key, phase):
            if (key not in ("catalog", "catalog-update", "environment", "textures")
                    and state.done(key) and not needs_output_repair(key)):
                return {"status": "done", "cached": True}
            # The first plan lasts through catalog extraction. Don't count deferred work
            # in its ETA while waiting for the second plan's individual step events.
            return {"status": "off"} if phase == "extra" and deferring_extras() else {}

        # The sound upkeep the run ends with is in the plan from its start: the time left counts it.
        upkeep = planned_sound_upkeep(args, steps)
        emit("plan", total=sum(item[3] for item in steps) + sum(row["weight"] for row in upkeep), steps=[
            {"key": k, "phase": p, "label": l, "weight": w, "available": a,
             **planned_status(k, p)} for k, p, l, w, a, *_ in steps] + upkeep)

        def runnable(item):
            key, phase, label, weight, available, *_ = item
            if attempt == 0 and key != "catalog":
                return False
            if args.core_only and phase != "core":
                return False
            if key == "textures" and writing:
                state.unmark(key)
            if state.done(key) and not needs_output_repair(key):
                emit("step", key=key, label=label, phase=phase, weight=weight, status="done", cached=True)
                return False
            if left_out(item):
                emit("step", key=key, label=label, phase=phase, weight=weight, status="left-out")
                return False
            if args.no_enhanced_sound and key.startswith("audio:"):
                if attempt:
                    off.append(key)
                emit("step", key=key, label=label, phase=phase, weight=weight, status="off")
                return False
            if deferring_extras() and phase != "core":
                # PLAY NOW: the textures wait for a later run, like the Enhanced sound above.
                emit("step", key=key, label=label, phase=phase, weight=weight, status="off")
                return False
            if not available:
                if attempt:
                    if not (state.kept and phase != "core"):
                        skipped.append(key)
                emit("step", key=key, label=label, phase=phase, weight=weight, status="unavailable")
                return False
            if later and phase == "core" and key not in ("catalog", "catalog-update"):
                writing.append(key)
            return True

        def finish(item, result, started):
            key, phase, label, weight, *_ = item
            owners = needs(item)["maps"]
            status = "done"
            if result is LEFT_OUT:
                status = "left-out"
            elif result and key.startswith("map:") and RUN.out(key[4:]):
                # Done, but left out meanwhile (an army it fields failed).
                status = "left-out"
                remove_map(key[4:])
            elif result and not (owners and unusable(key)):
                state.mark(key)
            elif owners:
                # An add-on's: its maps go without it (or, for its sound,
                # its battles play the original), the rest of the game
                # goes on.
                status = "left-out"
                reason = (unusable(key) if result else None) or why(result)
                if key.startswith("audio:"):
                    RUN.note(owners[0], "sound", key, reason)
                for map_id in owners if not key.startswith("audio:") else ():
                    RUN.leave_out(map_id, key, reason, state)
            else:
                status = "failed"
                if state.kept and phase != "core":
                    say(f"optional step {key} failed, left for a later run: {why(result)}")
                else:
                    failed.append(key)
                    failures.append({"key": key, "label": label, "reason": why(result), "cause": cause(result)})
            emit("step", key=key, label=label, phase=phase, weight=weight, status=status,
                 seconds=round(time.time() - started, 1))

        def finish_announcing(item, result, started):
            finish(item, result, started)
            if attempt:
                announce_playable(state)

        run_steps([item for item in steps if runnable(item)], args.jobs, finish_announcing, stop_when_full=True)
        if attempt:
            announce_playable(state)

    core_failed = [key for key in failed if key in ("catalog", "shell", "common")]
    if not core_failed:
        from zero_voices import prepare_voices
        prepare_voices(GAME, PUBLIC / "audio", swbf2=False)
    # Complete only after the full plan: nothing failed, nothing skipped for a
    # missing tool, and not stopped at --core-only. The app re-runs otherwise,
    # where finished steps are skipped. The Enhanced sound left out by choice
    # and add-on maps left out don't count against it. extras says whether
    # the folder has the Enhanced sound (left out by choice, and not there
    # from an earlier run) and how many steps adding it takes.
    # A background run that kept the record complete counts the battles it could not enhance too.
    sound_missing = len(off) + (sum(1 for item in steps if item[0].startswith("audio:") and item[0] not in off
                                    and not state.done(item[0]) and not left_out(item)) if state.kept else 0)
    state.save(finished=time.time(), failed=failed, failures=failures, skipped=skipped, complete=not args.core_only,
               extras={"enhancedSound": not sound_missing, "soundSteps": sound_missing}, addOnFailures=RUN.failures)
    if not args.core_only:
        maintain_sound(args, locked=True, planned=upkeep)
    emit("finished", failed=failed, failures=failures, addOnFailures=RUN.failures)
    return 1 if core_failed else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as error:  # noqa: BLE001 - the player gets a plain message; the log gets the whole trace
        import traceback
        traceback.print_exc()
        emit("error", message=plainly(error, "preparing the game"))
        sys.exit(1)
