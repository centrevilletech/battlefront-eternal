"""A replacement mod's user scripts read as class rules for the 2005 game (docs/mods-internals.md).

A mod's data/_lvl_pc/user_script_N.lvl runs in every mission, where the game's patched
interface runs it, and sets class properties by the flag files the mod's options place
(side/skinchanger/*.txt). tools/zero_mod2.py runs this as its `skins` step. Never running the
mod's code, the script recorder (`bfe-script-tool userscripts`) replays each mission with
those scripts for the default flag files, for each choice, and for each set of choices of
groups that change the same classes, and records the class properties they set (beside the
mission alone, whose own settings are not the scripts'). Written under skins/<mod id>/:

- rules.json: per mission, what the defaults set and what each choice changes, each rule with
  what Battlefront Eternal does with it: "look" (the client draws it), "play" (the battle's
  admission takes it for a server's choice), "skeleton" (a look while it names the class's
  prepared skeleton), "ignored" (low detail models or unused channels) or
  "unsupported" (the class keeps its prepared look), and the problems met during preparation;
- actors/ and textures/: the bodies and pictures the look rules name, from the side archives
  the replay reads, retaining the first definition in that replay's package order.
  Each replacement body has a matching .cloth file, empty of pieces for a bare model.

A replay that fails is never read as a change: a mission whose replay alone or with the
defaults failed is left out, and so is a choice whose replay failed there. The choices that
change nothing Battlefront Eternal shows are listed as hidden, and so are the groups left
without such a choice: the MODS screen leaves them out.

Usage: zero_mod_skins.py --prepared DIR --base DIR --missions FILE --mod-id ID
"""

import argparse
import itertools
import json
import math
import os
import subprocess
import sys
import tempfile
import threading
import time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import NamedTuple, Optional

import zero_memory
from zero_family import script_tool, script_tool_args
from zero_mod_options import load_options_spec
from zero_mod_replace import SWBF2_NO_EFFECT_TARGETS, load_replaces
from zero_paths import GAME, PUBLIC, write_text_lf
from zero_retry import rmtree
from zero_skin_sources import BODY_NAME, SkinSources, side_reads

SCHEMA = 1
SKINS_DIR = "skins"
# Drawn by the client (rust/bfe-content-native/src/looks.rs).
OVERRIDES = ("overridetexture", "overridetexture2")
ADDON_KEYS = frozenset({"animatedaddon", "animationaddon", "addonattachjoint"})
DRAWN = frozenset({"geometryname", "geometryaddon", "firstperson", *OVERRIDES, "skeletonrootscale", *ADDON_KEYS})
# Nothing drawn differs: the client always draws the full model and the third person body.
IGNORED = frozenset({"geometrylowres", "skeletonlowres"})
# Taken by the battle's admission for a server's choice (rust/content/src/mod_rules.rs).
PLAY = frozenset({"collisionrootscale"})
# Sets of choices of one cluster replayed together, of all clusters, and every configuration
# replayed (the defaults, each choice and those sets).
COMBO_LIMIT = 128
TOTAL_COMBO_LIMIT = 256
CONFIGURATION_LIMIT = 512
# Missions replayed by one run of the script recorder, whose output stays in memory.
MISSION_BATCH = 8
RUN_TIMEOUT_SECONDS = 1800
# Replays (missions by configurations) in one recorder run: small enough that a finished
# batch lands, and progress with it, every few seconds on a slow computer, and that a
# wedged batch can be split down to the mission that wedges.
REPLAYS_PER_BATCH = 512
# A batch's allowance: a base for starting the recorder on a computer whose antivirus
# inspects each new program, then so much a replay (measured at a few milliseconds on a
# fast computer, so a wide margin). A batch past it is stopped and split, never waited
# on: see replay_recorded.
BATCH_BASE_TIMEOUT = 20
BATCH_PER_REPLAY_TIMEOUT = 0.25
# Every replay pass of the step together may take this long: past it the step fails
# plainly instead of holding the preparation for an hour.
STEP_REPLAY_LIMIT_SECONDS = 1800
# Distinct batches that fail before any batch has finished before the step gives up
# plainly: a recorder that cannot run at all must say so in minutes, not retry forever.
FAILED_BATCHES_BEFORE_GIVING_UP = 3
# Recorders running at once at most, and what each is planned at: each holds its archives
# and its printed record, and a computer with little memory must not be filled with them.
MAX_REPLAY_WORKERS = 4
RECORDER_MB = 512
PROBLEM_LIMIT = 40
# Calls that only ask the game something: nothing they do is left unread.
QUERY_PREFIXES = ("Get", "Is", "ScriptCB_Get", "ScriptCB_Is", "uf_is", "uf_get", "print")


def norm_target(target):
    text = (target or "").strip().replace("\\", "/").lstrip("/").lower()
    return text[len("data/_lvl_pc/"):] if text.startswith("data/_lvl_pc/") else text


def choice_flags(choice):
    """{flag file: present} that a choice places."""
    flags = {}
    for sub in choice.get("files") or []:
        action = sub.get("action") or {}
        if action.get("kind") == "flag-file":
            flags[norm_target(sub.get("target"))] = action.get("present", True) is not False
    return flags


def other_actions(choice):
    """Whether a choice does anything but place flag files (a sound, an overlay, a disable): it
    is never hidden for what its flags show."""
    return any((sub.get("action") or {}).get("kind") != "flag-file" for sub in choice.get("files") or [])


def default_choice(group):
    choices = group.get("choices") or []
    return next((c for c in choices if c.get("id") == group.get("default")), choices[0] if choices else {})


def plain_id(text):
    """An option id the rules can key on: `=` and `&` join them there."""
    return isinstance(text, str) and bool(text) and "=" not in text and "&" not in text


def flag_groups(spec):
    return [g for g in spec.get("options") or [] if any(choice_flags(c) for c in g.get("choices") or [])]


def script_switches(spec, scripts):
    """The choices that take user scripts out (a `disable` of their archive), each as (group,
    choice, the scripts left): such a choice is replayed with the scripts it leaves, so it takes
    away only what the scripts it disables set."""
    names = {f"{name}.lvl" for name, _ in scripts}
    out = []
    for group in spec.get("options") or []:
        if not plain_id(group.get("id")):
            continue
        for choice in group.get("choices") or []:
            off = {norm_target(sub.get("target")) for sub in choice.get("files") or []
                   if (sub.get("action") or {}).get("kind") == "disable"} & names
            if off and plain_id(choice.get("id")) and choice.get("id") != default_choice(group).get("id"):
                out.append((group, choice.get("id"), [(name, path) for name, path in scripts if f"{name}.lvl" not in off]))
    return out


def archive(path):
    """Whether a file is a game archive (a mod may ship an empty user script to blank one)."""
    try:
        with open(path, "rb") as f:
            return f.read(4) == b"ucfb"
    except OSError:
        return False


def user_scripts(replaces):
    """(script name, archive) of each user_script_N.lvl the mod brings, in the game's order."""
    found = []
    for target, path in (replaces or {}).items():
        stem = target[:-4] if target.endswith(".lvl") else ""
        if target in SWBF2_NO_EFFECT_TARGETS:
            continue
        if "/" not in target and stem.startswith("user_script_") and stem[12:].isdigit() and archive(path):
            found.append((int(stem[12:]), stem, Path(path)))
    return [(stem, path) for _, stem, path in sorted(found)]


def physical_files(root, groups):
    """Published game files only. The configurator owns every managed flag, even when absent."""
    managed = {path for group in groups for choice in group["choices"] for path in choice_flags(choice)}
    return {path.relative_to(root).as_posix().lower() for path in root.rglob("*")
            if path.suffix.lower() in (".lvl", ".lvc", ".mvs", ".texture", ".txt") and path.is_file()} - managed


def present_files(groups, chosen, physical=()):
    """The flag files present when each group in `chosen` has that choice and the rest their defaults."""
    flags = {}
    for group in groups:
        flags.update(choice_flags(default_choice(group)))
    for group in groups:
        choice = chosen.get(group["id"])
        if choice is None:
            continue
        for key in choice_flags(default_choice(group)):
            flags[key] = False
        flags.update(choice_flags(choice))
    disabled = {norm_target(sub.get("target")) for choice in chosen.values() for sub in choice.get("files") or []
                if (sub.get("action") or {}).get("kind") == "disable"}
    return sorted((set(physical) | {k for k, v in flags.items() if v}) - disabled)


def step_progress(fraction):
    if os.environ.get("BFE_STEP_PROGRESS"):
        print("@@" + json.dumps({"event": "progress", "progress": round(fraction, 3)}), flush=True)


class _BatchFailed(Exception):
    """One recorder run that did not finish, with the plain reason its replays carry."""


class _Stalls:
    """How the batches of the step's replay passes have gone, shared by their workers and
    kept across passes: the step's total time limit, and a recorder whose first distinct
    batches all fail being given up on plainly instead of retried per mission."""

    def __init__(self, deadline):
        self.lock = threading.Lock()
        self.deadline = deadline
        self.failed_batches = set()
        self.succeeded = False
        self.last_reason = ""

    def attempt(self, origin):
        """The seconds left for one recorder run of batch `origin`, or a plain failure."""
        with self.lock:
            if not self.succeeded and len(self.failed_batches - {origin}) >= FAILED_BATCHES_BEFORE_GIVING_UP:
                raise RuntimeError(
                    "The class looks could not be read: the script recorder did not finish "
                    f"its first {FAILED_BATCHES_BEFORE_GIVING_UP} batches ({self.last_reason}). "
                    "Close other programs and prepare the mod again.")
            left = self.deadline - time.monotonic()
            if left <= 0:
                raise RuntimeError(
                    "The class looks could not be read: reading them passed the step's "
                    f"{STEP_REPLAY_LIMIT_SECONDS} second limit ({self.last_reason or 'still running'}). "
                    "Close other programs and prepare the mod again.")
            return left

    def failure(self, origin, reason):
        print(f"skins: a replay batch did not finish: {reason}", flush=True)
        with self.lock:
            self.failed_batches.add(origin)
            self.last_reason = reason

    def success(self):
        with self.lock:
            self.succeeded = True


def _batch_timeout(replays, stalls, origin):
    return max(1.0, min(RUN_TIMEOUT_SECONDS,
                        BATCH_BASE_TIMEOUT + BATCH_PER_REPLAY_TIMEOUT * max(1, replays),
                        stalls.attempt(origin)))


def _attempt(exe, spec, path, stalls, origin):
    """One recorder run's runs, or _BatchFailed with the plain reason it did not finish.
    Only a failure of the recorder process itself lands here: an error the recorder
    reports for one replay stays in its runs, as before."""
    replays = len(spec["missions"]) * len(spec["configurations"])
    timeout = _batch_timeout(replays, stalls, origin)
    path.write_text(json.dumps(spec), encoding="utf-8")
    try:
        run = subprocess.run([str(exe), *script_tool_args(), "userscripts", str(path)], capture_output=True,
                             text=True, encoding="utf-8", errors="replace", timeout=timeout)
    except subprocess.TimeoutExpired:
        reason = f"the user script replay did not finish (timed out after {timeout:.0f} seconds)"
        stalls.failure(origin, reason)
        raise _BatchFailed(reason)
    except OSError as error:
        reason = f"the script recorder could not be run ({error})"
        stalls.failure(origin, reason)
        raise _BatchFailed(reason)
    if run.returncode != 0:
        tail = (run.stderr or run.stdout or "").strip().splitlines()
        reason = (f"bfe-script-tool userscripts failed (rc={run.returncode})"
                  + (f": {tail[-1][:200]}" if tail else ""))
        stalls.failure(origin, reason)
        raise _BatchFailed(reason)
    try:
        found = json.loads(run.stdout).get("runs")
    except (ValueError, AttributeError):
        found = None
    if not isinstance(found, list):
        reason = "bfe-script-tool userscripts printed no runs"
        stalls.failure(origin, reason)
        raise _BatchFailed(reason)
    stalls.success()
    return found


def _run_batch(exe, scripts, choices, present, missions, start, work, label, stalls, origin):
    """The runs of `missions` (the slice of the pass starting at `start`, of batch
    `origin`): a batch whose recorder process fails is split until the mission behind
    it stands alone, retried once alone, and then the step fails naming that mission.
    A mod is never marked complete with looks lost to a process failure."""
    spec = {
        "userScripts": [{"archive": str(path), "script": name} for name, path in scripts],
        "record": ["SetClassProperty", "SetAIVehicleNotifyRadius"],
        "missions": [{"id": m["key"], "archive": m["archive"], "script": m["script"],
                      "campaign": bool(m.get("campaign"))} for m in missions],
        "present": present,
        "configurations": choices,
    }
    path = work / f"{label}-{start}-{start + len(missions)}.json"
    try:
        return _attempt(exe, spec, path, stalls, origin)
    except _BatchFailed as failed:
        if len(missions) > 1:
            half = len(missions) // 2
            return (_run_batch(exe, scripts, choices, present, missions[:half], start, work, label, stalls, origin)
                    + _run_batch(exe, scripts, choices, present, missions[half:], start + half, work, label,
                                 stalls, origin))
        try:
            return _attempt(exe, spec, path, stalls, origin)
        except _BatchFailed:
            raise RuntimeError(
                "The class looks could not be read: the script recorder did not finish "
                f"{missions[0]['key']} ({failed}). Close other programs and prepare the mod again.") from failed


def _replay_batches(missions, scripts, configurations, work, label, span, jobs, stalls):
    """Each batch's runs in mission order, the batches themselves run side by side (up to
    `jobs` recorders): progress lands as each batch finishes, and no batch is waited on
    past its allowance. Configurations that place the same files replay once under the
    first one's name; their runs are read back under every name that places them."""
    exe = script_tool()
    if exe is None or not exe.exists():
        raise FileNotFoundError("BFE_SCRIPT_TOOL is not set or does not exist; reading user scripts requires bfe-script-tool")
    # The full install index is generally identical across hundreds of configurations. Keep
    # it once in the recorder's bounded input. Disabled files stay specific to each replay.
    common = set(configurations[0][1]) if configurations else set()
    for _, present in configurations[1:]:
        common.intersection_update(present)
    # Configurations over the same common index replay the same when what each adds to it
    # is the same: those few flag files are the dedupe key, never the whole index.
    unique, alias = [], {}
    for cid, present in configurations:
        delta = frozenset(set(present) - common)
        for other, held in unique:
            if held == delta:
                alias[cid] = other
                break
        else:
            unique.append((cid, delta))
            alias[cid] = cid
    choices = [{"id": cid, "present": sorted(delta)} for cid, delta in unique]
    per = max(1, REPLAYS_PER_BATCH // len(unique)) if unique else MISSION_BATCH
    batches = [(at, missions[at:at + per]) for at in range(0, len(missions), per)]
    done = [0]
    lock = threading.Lock()

    def landed(batch):
        with lock:
            done[0] += len(batch)
            step_progress(span[0] + (span[1] - span[0]) * done[0] / len(missions))

    def expand(batch, runs):
        held = {(r.get("mission"), r.get("configuration")): r for r in runs}
        out = []
        for mission in batch:
            for cid, _ in configurations:
                run = held.get((mission["key"], alias[cid]))
                if run is not None:
                    out.append({**run, "configuration": cid} if run.get("configuration") != cid else run)
        return out

    # Batches are read back in mission order as each lands, so a reader can reduce one
    # before the next is held; progress counts them as they finish, in any order. Only a
    # few batches are ever queued, and each is dropped as it is read.
    if jobs <= 1 or len(batches) <= 1:
        for index, (at, batch) in enumerate(batches):
            runs = _run_batch(exe, scripts, choices, sorted(common), batch, at, work, label, stalls,
                              (label, index))
            landed(batch)
            yield expand(batch, runs)
    else:
        with ThreadPoolExecutor(max_workers=jobs) as pool:
            pending = {}

            def submit(index):
                at, batch = batches[index]
                future = pool.submit(_run_batch, exe, scripts, choices, sorted(common), batch, at, work, label,
                                     stalls, (label, index))
                future.add_done_callback(lambda _done, held=batch: landed(held))
                pending[index] = future

            for index in range(min(2 * jobs, len(batches))):
                submit(index)
            for index, (_, batch) in enumerate(batches):
                runs = pending.pop(index).result()
                if index + 2 * jobs < len(batches):
                    submit(index + 2 * jobs)
                yield expand(batch, runs)


def replay_workers(jobs):
    """Recorders at once: the cores offered, the step's cap, and the free memory at
    RECORDER_MB each (one whatever the memory, as the work must go on)."""
    offered = int(jobs) if jobs else 0
    if not offered:
        try:
            offered = int(os.environ.get("BFE_SKINS_JOBS") or 0)
        except ValueError:
            offered = 0
    workers = max(1, min(MAX_REPLAY_WORKERS, offered)) if offered > 0 else min(4, os.cpu_count() or 1)
    free = zero_memory.available()
    room = zero_memory.UNKNOWN if free is None else free - zero_memory.RESERVE_MIN
    return max(1, min(workers, max(1, room // (RECORDER_MB * zero_memory.MB))))


def replay(missions, scripts, configurations, work, label, span=(0., 1.), jobs=None, stalls=None):
    """The script recorder's runs of each mission for each configuration, in batches of a
    bounded replay count so no run's record grows past what it is allowed to print."""
    stalls = stalls or _Stalls(time.monotonic() + STEP_REPLAY_LIMIT_SECONDS)
    return [run for batch in _replay_batches(missions, scripts, configurations, work, label, span,
                                             replay_workers(jobs), stalls) for run in batch]


def replay_recorded(missions, scripts, configurations, work, label, span=(0., 1.), jobs=None, stalls=None):
    """replay() read batch by batch (recorded() of the whole pass): a batch's record is
    reduced to its class properties as it lands and then dropped, so only a few batches'
    prints ever stand in memory together. A "same" run names another configuration of
    its own mission, always in its batch, so the reading is the whole pass's."""
    stalls = stalls or _Stalls(time.monotonic() + STEP_REPLAY_LIMIT_SECONDS)
    out, failed, errors = {}, set(), []
    for batch in _replay_batches(missions, scripts, configurations, work, label, span,
                                  replay_workers(jobs), stalls):
        held, missed, more = recorded(batch)
        out.update(held)
        failed |= missed
        errors += more
    return out, failed, errors


def value_text(value):
    if isinstance(value, bool):
        return "1" if value else "0"
    if isinstance(value, (int, float)):
        return format(float(value), ".14g")
    return value if isinstance(value, str) else None


class Replay(NamedTuple):
    properties: dict
    reads: list
    calls: Counter
    skin_requests: list


def recorded(runs):
    """Return each successful replay by mission and configuration, the keys of failures
    (including runs marked as the same as a failed run), and the failures' messages."""
    out, failed, errors = {}, set(), []
    for run in runs:
        key = (run.get("mission"), run.get("configuration"))
        if "error" in run:
            failed.add(key)
            errors.append(f"{key[0]} ({key[1]}): {run['error']}")
            continue
        if "same" in run:
            out[key] = ("same", run["same"])
            continue
        props, reads, calls, skin_requests = {}, [], Counter(), []
        for call in (run.get("manifest") or {}).get("calls") or []:
            name, args = call.get("name"), call.get("args") or []
            # The recorder calls the mission's own PostLoad as a placeholder. Only
            # the extra scripts' PostLoad assignments override the native setup.
            if name == "SetAIVehicleNotifyRadius" and args and type(args[0]) in (int, float):
                if call.get("phase") == "ScriptPostLoad" and math.isfinite(args[0]) and args[0] > 0:
                    props[("@mission", "aivehiclenotifyradius")] = value_text(args[0])
                elif call.get("phase") != "ScriptInit":
                    calls[(name, json.dumps(args, sort_keys=True))] += 1
            elif name == "SetClassProperty" and len(args) >= 3 and isinstance(args[0], str) and isinstance(args[1], str):
                value = value_text(args[2])
                if value is not None and args[0].lower() != "@mission":
                    props[(args[0].lower(), args[1].lower())] = value
            elif name == "mission:ChangeSkin" and call.get("phase") == "ScriptInit":
                if len(args) == 1 and isinstance(args[0], str) and args[0]:
                    skin_requests.append(args[0])
            elif name == "ReadDataFile" and args and isinstance(args[0], str):
                reads.append(tuple(a for a in args if isinstance(a, str)))
            elif name == "uf_updateClassIndex":
                # The recorder updates the index used by subsequent uf_isKnownClass calls.
                continue
            elif isinstance(name, str) and not name.startswith("mission:") and not name.startswith(QUERY_PREFIXES):
                calls[(name, json.dumps(args, sort_keys=True))] += 1
        out[key] = Replay(props, reads, calls, skin_requests)
    for key, entry in list(out.items()):
        if entry[0] == "same":
            source = out.get((key[0], entry[1]))
            if source is None or source[0] == "same":
                del out[key]
                failed.add(key)
            else:
                out[key] = source
    return out, failed, errors


def replays_of(missions, configs, alone, runs):
    """Per mission, what the user scripts set for each configuration whose replay ran, beside the
    mission's own settings: ({mission: {configuration: {(class, property): value}}}, [missions
    left out]). A mission whose replay alone or with the defaults failed is left out, and so is a
    configuration whose replay failed there: a failure is never read as a change."""
    per_mission, skipped = {}, []
    for mission in missions:
        own = alone.get((mission, "mission"))
        if own is None or (mission, "base") not in runs:
            skipped.append(mission)
            continue
        found = {}
        for cid in configs:
            entry = runs.get((mission, cid))
            if entry is not None:
                found[cid] = {k: v for k, v in entry.properties.items() if own.properties.get(k) != v}
        per_mission[mission] = found
    return per_mission, skipped


def unread_calls(missions, configs, alone, runs):
    """The functions other than class properties the user scripts call to change the game (a hero,
    a unit count, an army): what the mission alone does not call so. Not read here."""
    names = set()
    for mission in missions:
        own = alone.get((mission, "mission"))
        if own is None:
            continue
        for cid in configs:
            entry = runs.get((mission, cid))
            if entry is not None:
                names.update(name for name, _ in entry.calls - own.calls)
    return sorted(names)


def combo_count(options):
    """How many sets of two or more choices `options` make (each group's [None] and its choices
    other than the default), counted before any is made."""
    total = 1
    for choices in options:
        total *= len(choices)
    return total - 1 - sum(len(choices) - 1 for choices in options)


def prepared_mask(roots, side, model):
    """Mirror the native reader. Only unmarked legacy bodies can lack channel metadata."""
    if not BODY_NAME.fullmatch(model):
        return None
    for root in roots:
        folder = Path(root) / "sides" / side / "actors"
        actor = folder / f"{model}.json"
        if not actor.is_file():
            continue
        path = folder / f"{model}.skin"
        if not path.exists() and not (folder / "skin.version").exists():
            return None
        try:
            parts = json.loads(actor.read_bytes()).get("parts")
            if isinstance(parts, list) and path.stat().st_size == len(parts):
                channels = path.read_bytes()
                if all(n <= 2 for n in channels):
                    return frozenset(channels)
        except (OSError, ValueError):
            pass
        return frozenset()
    return None


def prepared_classes(roots):
    """The mod overlays stock by side and class, including isolated add-on sides."""
    out, masks = {}, {}
    for root in roots:
        for units_file in sorted(Path(root).glob("sides/*/units.json")):
            try:
                units = json.loads(units_file.read_bytes()).get("units") or {}
            except (OSError, ValueError):
                continue
            for name, unit in units.items():
                side = units_file.parent.name.lower()
                key = f"{side}/{name.lower()}"
                if key in out or not isinstance(unit, dict):
                    continue
                props = {}
                for pair in unit.get("properties") or []:
                    if isinstance(pair, list) and len(pair) == 2:
                        props[str(pair[0]).lower()] = str(pair[1])
                model = (unit.get("model") or "").lower()
                if (side, model) not in masks:
                    masks[side, model] = prepared_mask(roots, side, model)
                out[key] = {"side": side, "base": (unit.get("base") or "").lower(), "model": model,
                            "package": (unit.get("package") or "").lower(), "props": props, "mask": masks[side, model]}
    return out


def same_value(a, b):
    if a is None or b is None:
        return a is None and b is None
    try:
        return abs(float(a) - float(b)) < 1e-6
    except ValueError:
        return a.strip().lower() == b.strip().lower()


def prepared_value(info, prop):
    if prop == "geometryname":
        return info["model"] or info["props"].get(prop)
    if prop == "geometryaddon" or prop in OVERRIDES:
        return info["props"].get(prop, "")
    return info["props"].get(prop)


def applied(rules, prepared):
    """What a composed rule set does to each class it names: {class: frozenset((property, value))},
    a class with an unsupported change (or a skeleton other than its own) keeping all it had."""
    by_class = {}
    for (cls, prop), (value, status) in rules.items():
        by_class.setdefault(cls, []).append((prop, value, status))
    out = {}
    for cls, entries in by_class.items():
        if cls == "@mission":
            out[cls] = frozenset((p, v) for p, v, s in entries if s == "play")
            continue
        info = prepared.get(cls)
        if info is None:
            continue
        changed = [(p, v, s) for p, v, s in entries if not same_value(v, prepared_value(info, p))]
        if any(s in ("unsupported", "skeleton") for _, _, s in changed):
            continue
        kept = frozenset((p, v.lower()) for p, v, s in changed if s in ("look", "play"))
        if kept:
            out[cls] = kept
    return out


def compose(base, deltas):
    rules = dict(base)
    for delta, scope in deltas:
        for key, entry in delta.items():
            if entry is None:
                rules.pop(key, None)
            elif scope == "server-choice" or entry[1] != "play":
                rules[key] = entry
    return rules


class Asset(NamedTuple):
    """Original script spelling, behavior, and the optional replay-specific resource ID."""
    value: str
    status: str
    key: Optional[str] = None


def resolve_look(sources, scope, prepared, properties):
    """Keep play rules class-wide. Bind presentation to the side and package actually loaded."""
    out = {}
    for (cls, prop), value in properties.items():
        if cls == "@mission":
            out[cls, prop] = value
            continue
        for side, names in scope.sides.items():
            unit = f"{side}/{cls}"
            info = prepared.get(unit)
            if not info or info["base"] != "soldier" or (names and cls not in names and info["package"] not in names):
                continue
            if prop in PLAY:
                out[unit, prop] = value
                continue
            if prop == "geometryname":
                actor = sources.actor(scope, value.strip().lower())
                if actor:
                    out[unit, prop] = Asset(value.strip(), "look", actor[0])
                elif not same_value(value, info["model"]):
                    sources.problem(f"{unit}: no body {value!r} in the selected side packages")
                    out[unit, prop] = Asset(value, "unsupported")
            elif prop == "geometryaddon":
                name = value.strip().lower()
                if name in ("", "rep_addon_blank"):
                    out[unit, prop] = Asset("", "look")
                elif actor := sources.actor(scope, name, addon=True):
                    out[unit, prop] = Asset(value.strip(), "look", actor[0])
                else:
                    sources.problem(f"{unit}: missing accessory {value!r}, keeping its prepared equipment")
                    out[unit, prop] = Asset(value, "ignored")
            elif prop in OVERRIDES:
                model = properties.get((cls, "geometryname"))
                actor = sources.actor(scope, model.strip().lower()) if model else None
                mask = actor[1] if actor else info["mask"]
                if mask is not None and OVERRIDES.index(prop) + 1 not in mask:
                    continue
                name = value.strip()
                sheet = sources.texture(scope, name) if name else None
                if name and not sheet:
                    sources.problem(f"{unit}: missing {prop} {name!r}, keeping the body's material")
                out[unit, prop] = Asset(name if sheet else "", "look", sheet)
            else:
                out[unit, prop] = value
    for (unit, prop), value in list(out.items()):
        if prop in ADDON_KEYS and (addon := out.get((unit, "geometryaddon"))) and addon.status == "ignored":
            del out[unit, prop]
    return out


def capped(problems):
    """The problems, at most PROBLEM_LIMIT of them, the rest counted."""
    if len(problems) <= PROBLEM_LIMIT:
        return list(problems)
    return problems[:PROBLEM_LIMIT] + [f"and {len(problems) - PROBLEM_LIMIT} more"]


def plan_combos(clusters, by_id, default_id, budget, problems):
    """The sets of choices of each cluster of more than one group to replay together, as
    (key, {group: choice}); a cluster with more than COMBO_LIMIT sets, or past `budget` in all,
    has each choice read alone (`problems` says which)."""
    combos = []
    for cluster in (c for c in clusters if len(c) > 1):
        options = [[None] + [c for c in by_id[gid]["choices"] if c.get("id") != default_id[gid]] for gid in cluster]
        count = combo_count(options)
        if count > COMBO_LIMIT or len(combos) + count > budget:
            problems.append(f"{' + '.join(cluster)}: {count} sets of choices change the same classes; "
                            "each choice is read alone")
            continue
        for p in itertools.product(*options):
            chosen = {gid: c for gid, c in zip(cluster, p) if c is not None}
            if len(chosen) > 1:
                combos.append(("&".join(f"{gid}={c['id']}" for gid, c in chosen.items()), chosen))
    return combos


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n", 1)[0])
    parser.add_argument("--prepared", required=True, type=Path, help="the mod's prepared folder (its armies)")
    parser.add_argument("--base", required=True, type=Path, help="the prepared library")
    parser.add_argument("--missions", required=True, type=Path, help="JSON list of {key, archive, script, campaign}")
    parser.add_argument("--mod-id", required=True)
    parser.add_argument("--jobs", type=int, default=0, help="script recorders to run side by side")
    args = parser.parse_args()
    if not args.mod_id or not all(c.isalnum() or c in "-_." for c in args.mod_id) or args.mod_id.startswith("."):
        print(f"skins: invalid mod id {args.mod_id!r}", flush=True)
        return 2

    spec = load_options_spec() or {}
    problems = []
    groups = []
    for group in flag_groups(spec):
        if plain_id(group.get("id")) and all(plain_id(c.get("id")) for c in group.get("choices") or []):
            groups.append(group)
        else:
            problems.append(f"option {group.get('id')!r}: an id holds '=' or '&'; its choices are not read")
    scripts = user_scripts(load_replaces())
    out = PUBLIC / SKINS_DIR / args.mod_id
    if not groups or not scripts:
        print("skins: the mod has no user script or no flag file choices", flush=True)
        return 0
    missions = json.loads(args.missions.read_bytes())
    by_id = {g["id"]: g for g in groups}
    scope = {g["id"]: g.get("scope") or "player-choice" for g in groups}
    default_id = {g["id"]: default_choice(g).get("id") for g in groups}

    # Each phase's time goes to the preparation log: the next report of a slow step
    # should settle which phase held it.
    clock = [time.monotonic()]

    def phase(name):
        now = time.monotonic()
        print(f"skins: {name} in {now - clock[0]:.1f}s", flush=True)
        clock[0] = now

    # A choice that takes user scripts out is replayed with the scripts it leaves (and its own flag
    # files): what it changes is what the scripts it disables set.
    physical = physical_files(GAME, groups)
    phase(f"listed {len(physical)} game files")
    switches = []
    for group, choice, left in script_switches(spec, scripts):
        scope.setdefault(group["id"], group.get("scope") or "player-choice")
        chosen = {group["id"]: c for c in group.get("choices") or [] if c.get("id") == choice}
        switches.append((f"{group['id']}={choice}", left, present_files(groups, chosen, physical)))
    switched = {cid for cid, _, _ in switches}
    singles = [(f"{g['id']}={c['id']}", {g["id"]: c}) for g in groups for c in g["choices"]
               if c.get("id") != default_id[g["id"]] and f"{g['id']}={c['id']}" not in switched]
    if len(singles) + len(switches) + 1 > CONFIGURATION_LIMIT:
        problems.append(f"{len(singles) + len(switches)} choices to read, more than {CONFIGURATION_LIMIT - 1}; "
                        "the user scripts are not read")
        write_rules(out, spec, scripts, groups, scope, {}, [], [], {}, {}, set(), [], problems)
        return 0
    configurations = [("base", present_files(groups, {}, physical))]
    configurations.extend((cid, present_files(groups, chosen, physical)) for cid, chosen in singles)
    keys = [m["key"] for m in missions]
    work = Path(tempfile.mkdtemp(prefix="skins-", dir=PUBLIC))
    stalls = _Stalls(time.monotonic() + STEP_REPLAY_LIMIT_SECONDS)
    print(f"skins: {len(missions)} missions, {len(configurations)} configurations, "
          f"{replay_workers(args.jobs)} recorders at once", flush=True)
    try:
        # The combinations are only known after the individual choices have
        # run. Reserve their own share and leave the final part for the assets.
        first = 0.5 / (1 + len(configurations) + len(switches))
        alone, _, errors = replay_recorded(missions, [], [("mission", sorted(physical))], work, "alone",
                                            (0., first), jobs=args.jobs, stalls=stalls)
        phase(f"replayed {len(missions)} missions alone")
        stop = first * (1 + len(configurations))
        runs, _, more = replay_recorded(missions, scripts, configurations, work, "first", (first, stop),
                                         jobs=args.jobs, stalls=stalls)
        phase(f"replayed {len(missions) * len(configurations)} choices")
        errors += more
        for at, (cid, left, present) in enumerate(switches):
            extra, _, more = replay_recorded(missions, left, [(cid, present)], work, f"switch-{at}",
                                             (stop + first * at, stop + first * (at + 1)), jobs=args.jobs,
                                             stalls=stalls)
            runs.update(extra)
            errors += more
        if switches:
            phase(f"replayed {len(switches)} script switches")
        singles_seen, _ = replays_of(keys, ["base"] + [cid for cid, _ in singles], alone, runs)

        # Groups that change the same classes are replayed together, choice by choice.
        touched = {}
        for found in singles_seen.values():
            base = found["base"]
            for cid, _ in singles:
                mine = found.get(cid)
                if mine is None:
                    continue
                group = cid.split("=", 1)[0]
                touched.setdefault(group, set()).update(
                    (k[0],) for k in set(base) | set(mine) if base.get(k) != mine.get(k))
        clusters = []
        for group in groups:
            joined = [c for c in clusters if any(touched.get(group["id"], set()) & touched.get(o, set()) for o in c)]
            merged = [group["id"]]
            for c in joined:
                clusters.remove(c)
                merged = c + merged
            clusters.append(sorted(merged, key=lambda gid: [g["id"] for g in groups].index(gid)))
        budget = min(TOTAL_COMBO_LIMIT, CONFIGURATION_LIMIT - len(configurations))
        combos = [(key, present_files(groups, chosen, physical))
                  for key, chosen in plan_combos(clusters, by_id, default_id, budget, problems)]
        if combos:
            extra, _, more = replay_recorded(missions, scripts, combos, work, "combos", (0.5, 0.9),
                                              jobs=args.jobs, stalls=stalls)
            phase(f"replayed {len(missions) * len(combos)} sets of choices")
            runs.update(extra)
            errors += more
    finally:
        rmtree(work, ignore_errors=True)

    configs = ["base"] + [cid for cid, _ in singles] + [cid for cid, _, _ in switches] + [key for key, _ in combos]
    per_mission, skipped = replays_of(keys, configs, alone, runs)
    if skipped:
        problems.append(f"{len(skipped)} of {len(keys)} missions could not be replayed with the user scripts; "
                        "their classes keep the mod's prepared looks there")
    if not per_mission:
        problems.append("no mission could be replayed with the user scripts: the mod's class looks are not read")
    unread = unread_calls(keys, configs, alone, runs)
    if unread:
        problems.append(f"the user scripts also call {', '.join(unread)}: not read here, the battle plays without them")
    problems.extend(errors)

    step_progress(0.9)
    prepared = prepared_classes([args.prepared, args.base])
    phase(f"read {len(prepared)} prepared classes")
    sources = SkinSources(GAME, out, problems)
    for number, mission in enumerate(missions, 1):
        key = mission["key"]
        found = per_mission.get(key, {})
        for cid, properties in found.items():
            reads = tuple(side_reads(mission, runs[key, cid].reads))
            found[cid] = resolve_look(sources, sources.scope(reads), prepared, properties)
        if number % MISSION_BATCH == 0 or number == len(missions):
            step_progress(0.9 + 0.07 * number / len(missions))
    phase("wrote the bodies the looks name")
    written, texture_paths = sources.finish(lambda part: step_progress(0.97 + 0.02 * part))
    phase(f"wrote {len(texture_paths)} pictures")
    # A choice taking scripts out of a group with flag files counts as any other of the group (it
    # does more than place flag files, so it is never hidden).
    shown = singles + [(f"{g['id']}={c['id']}", {g["id"]: c}) for g in groups for c in g["choices"]
                       if f"{g['id']}={c['id']}" in switched]
    write_rules(out, spec, scripts, groups, scope, per_mission, configs, clusters, prepared, texture_paths,
                written, shown, problems, skin_requests={key: runs[key, "base"].skin_requests for key in per_mission})
    phase("wrote the rules")
    return 0


def rule_status(prepared, written, texture_paths):
    def status(cls, prop, value):
        if isinstance(value, Asset):
            return value.status
        if (cls, prop) == ("@mission", "aivehiclenotifyradius"):
            return "play"
        info = prepared.get(cls) or {}
        if prop in DRAWN:
            if info.get("base") != "soldier":
                return "unsupported"
            name = value.strip().lower()
            if prop == "firstperson":
                archive, _, model = name.rpartition(";")
                return "look" if archive.strip() and model.strip() else "ignored"
            if prop == "geometryname":
                return "look" if name in written else "unsupported"
            if prop == "geometryaddon":
                return "look" if name in ("", "rep_addon_blank") or name in written else "ignored"
            if prop in OVERRIDES:
                return "look" if not name or name in texture_paths else "ignored"
            return "look"
        if prop == "skeletonname":
            return "skeleton"
        if prop in IGNORED:
            return "ignored"
        if prop in PLAY and info.get("base") == "soldier":
            return "play"
        return "unsupported"
    return status


def mission_records(per_mission, configs, prepared, status, scope):
    """Store successful combinations even when they cancel. Credit a choice only when its
    removal changes what the other choices in the same replay show."""
    entries, entry_index, sets, set_index = [], {}, [], {}

    def entry_id(cls, prop, value):
        key = (cls, prop, value)
        if key not in entry_index:
            entry_index[key] = len(entries)
            target = cls.split("/", 1)[-1] if prop in PLAY else cls
            raw = value.value if isinstance(value, Asset) else value
            row = [target, prop, raw, status(cls, prop, value) if value is not None else None]
            if isinstance(value, Asset) and value.key:
                row.append(value.key)
            entries.append(row)
        return entry_index[key]

    def set_id(delta):
        ids = sorted(entry_id(cls, prop, value) for (cls, prop), value in sorted(delta.items()))
        key = tuple(ids)
        if key not in set_index:
            set_index[key] = len(sets)
            sets.append(ids)
        return set_index[key]

    def ruled(found):
        return {k: (None if v is None else ((v.key or v.value) if isinstance(v, Asset) else v, status(*k, v)))
                for k, v in found.items()}

    missions_out, works = {}, set()
    for key, found in per_mission.items():
        base = found["base"]
        record = {"base": set_id(base)}
        default = ruled(base)
        effects = {"base": applied(default, prepared)}
        for cid in configs[1:]:
            if cid not in found:
                continue
            delta = {k: found[cid].get(k) for k in set(base) | set(found[cid]) if base.get(k) != found[cid].get(k)}
            if delta or "&" in cid:
                record.setdefault("choices" if "&" not in cid else "combos", {})[cid] = set_id(delta)
            if not delta:
                effects[cid] = effects["base"]
                continue
            server = all(scope.get(part.split("=", 1)[0]) == "server-choice" for part in cid.split("&"))
            effects[cid] = applied(compose(default, [(ruled(delta), "server-choice" if server else "player-choice")]), prepared)
        for cid, effect in effects.items():
            if cid == "base":
                continue
            parts = cid.split("&")
            for part in parts:
                paired = "&".join(other for other in parts if other != part) or "base"
                if paired in effects and effect != effects[paired]:
                    works.add(part)
        missions_out[key] = record
    return entries, sets, missions_out, works


def hidden_of(groups, singles, works):
    """The choices that change nothing shown, by group, and the groups left with none that does.
    A choice that does anything besides placing flag files is never hidden."""
    hidden_choices = {}
    for cid, chosen in singles:
        group, choice = cid.split("=", 1)
        if cid not in works and not other_actions(chosen[group]):
            hidden_choices.setdefault(group, []).append(choice)
    hidden = sorted(g["id"] for g in groups
                    if len(hidden_choices.get(g["id"], [])) == sum(1 for c, _ in singles if c.split("=", 1)[0] == g["id"])
                    and hidden_choices.get(g["id"]))
    return hidden, {g: sorted(c) for g, c in sorted(hidden_choices.items()) if g not in hidden}


def write_rules(out, spec, scripts, groups, scope, per_mission, configs, clusters, prepared, texture_paths,
                written, singles, problems, *, skin_requests=None):
    status = rule_status(prepared, written, texture_paths)
    entries, sets, missions_out, works = mission_records(per_mission, configs, prepared, status, scope)
    # The helper has already run with the script's actual load order and option flags.
    # Match its outer calls at scene load without replaying the helper a second time.
    for key, requests in (skin_requests or {}).items():
        if requests:
            missions_out[key]["skinRequests"] = requests
    hidden, hidden_choices = hidden_of(groups, singles, works)
    stepped = sorted({f"{e[0]}.{e[1]}" for e in entries if e[3] == "unsupported"})
    rules = {
        "schema": SCHEMA,
        "scripts": [name for name, _ in scripts],
        "groups": {g["id"]: {"scope": scope.get(g["id"]) or g.get("scope") or "player-choice",
                             "default": default_choice(g).get("id")}
                   for g in groups + [group for group, _, _ in script_switches(spec, scripts)]},
        "switches": sorted({group["id"] for group, _, _ in script_switches(spec, scripts)}),
        "clusters": [c for c in clusters if len(c) > 1],
        "rules": entries,
        "sets": sets,
        "missions": missions_out,
        "actors": {name: f"actors/{name}.json" for name in sorted(written)},
        "textures": texture_paths,
        "hidden": hidden,
        "hiddenChoices": hidden_choices,
        "problems": capped(problems),
    }
    out.mkdir(parents=True, exist_ok=True)
    write_text_lf(out / "rules.json", json.dumps(rules, sort_keys=True))
    print(f"skins: {len(missions_out)} missions, {len(entries)} rules in {len(sets)} sets, "
          f"{len(written)} bodies, {len(texture_paths)} pictures; hidden: {', '.join(hidden) or 'none'}", flush=True)
    for name in stepped[:40]:
        print(f"  skins: not drawn here, the class keeps its look: {name}", flush=True)
    for problem in capped(problems):
        print(f"  skins: {problem}", flush=True)


def mod_id_of(spec):
    """The mod's id: the options spec names it, else its installed folder (mods/<id>/source)."""
    named = (spec or {}).get("modId")
    if isinstance(named, str) and named:
        return named
    source = (spec or {}).get("sourceDir") or ""
    return Path(source).parent.name if source else ""


def wanted(spec, replaces):
    """Whether the mod has user scripts and flag file choices to read."""
    return bool(spec and flag_groups(spec) and user_scripts(replaces))


def unread_scripts(spec, replaces):
    """What the preparation says of a mod's user scripts it does not read: those of a mod without
    flag file choices (they run in every mission as they are, and set what they set there)."""
    scripts = user_scripts(replaces)
    if not scripts or (spec and flag_groups(spec)):
        return []
    names = ", ".join(f"{name}.lvl" for name, _ in scripts)
    return [f"{names}: user scripts with no options to choose are not read here; the battle plays as the mod's other files have it"]


def problems_of(public_dir, mod_id):
    """The problems the step met, as the preparation lists them."""
    try:
        rules = json.loads((public_dir / SKINS_DIR / mod_id / "rules.json").read_bytes())
    except (OSError, ValueError):
        return []
    return [f"Class looks: {p}" for p in rules.get("problems") or [] if isinstance(p, str)]


def record_hidden(public_dir, mod_id, receipt_name):
    """Copy the choices and groups that change nothing shown into the options receipt."""
    try:
        rules = json.loads((public_dir / SKINS_DIR / mod_id / "rules.json").read_bytes())
    except (OSError, ValueError):
        return
    path = public_dir / receipt_name
    try:
        receipt = json.loads(path.read_bytes())
    except (OSError, ValueError):
        receipt = {"schema": 1, "choices": {}}
    receipt["hidden"] = rules.get("hidden") or []
    receipt["hiddenChoices"] = rules.get("hiddenChoices") or {}
    write_text_lf(path, json.dumps(receipt, indent=2, sort_keys=True))


if __name__ == "__main__":
    sys.exit(main())
