"""The Enhanced sound of a mod's own sound (docs/mods-internals.md), beside the library.

A mod that brings its own sound banks or streams (a replacement of `sound/*.lvl` or `common.bnk`,
or an add-on map's own sound) gets them through tools/enhance_audio.py as the game's own sound gets
them, in a working folder under the mod's folder:

- every sound bank and stream the battles read: the mod's own, else the library's (linked, never
  written), so a sample two banks share is treated as a whole preparation treats it;
- the library's own Enhanced sound as made before: a sample is made again only when its bytes
  differ from the game's (its record holds its source's digest), a stream's segment only when the
  mod's bytes for it differ, so what the mod did not change keeps the very files the library has;
- with BFE_ENHANCE_MOD_SOUND=1, so each of the mod's own items is measured first and one already
  at or above what the treatment makes (40 kHz or more with content to 17.5 kHz) plays as the mod
  made it.

Each battle's `audio/enhanced/<bank>/` (its manifest, its samples and the streams the library does not
play the same) then goes into the mod's folder; the files the library holds byte for byte at the same
place are dropped with the run's other copies of library files, and the overlay takes them from the
library again (rust/content/src/mods_overlay.rs).
"""

import hashlib
import json
import math
import os
import shutil
from functools import lru_cache
from pathlib import Path

from zero_retry import replace, rmtree

SKIP_BANKS = frozenset({"streams", "enhanced"})


def _link(source, target):
    """target as a hard link of source (a copy across volumes); False when source is missing."""
    if not source.is_file():
        return False
    target.parent.mkdir(parents=True, exist_ok=True)
    if target.exists():
        target.unlink()
    try:
        os.link(source, target)
    except OSError:
        shutil.copyfile(source, target)
    return True


def _read_json(path):
    try:
        return json.loads(path.read_bytes())
    except (OSError, ValueError):
        return None


def banks_in(audio):
    """The battles' sound banks an audio folder holds (`<bank>/sound.json`)."""
    if not audio.is_dir():
        return []
    return sorted(p.parent.name for p in audio.glob("*/sound.json") if p.parent.name not in SKIP_BANKS)


def _requests(banks, root):
    """What a mission's bank requests name, in order: [(request, its sub-level's bytes, None for a
    file of the game)]. Requests that find nothing are left out."""
    from zero_addon import normalize_addon_path, readable_archive
    from zero_paths import read_archive
    from zero_sound import archive_contents, bank_span, sound_file

    def level(request):
        path = sound_file(request, root)
        if not readable_archive(path):
            return None
        data, name = read_archive(path), request.partition(";")[2]
        span = bank_span(archive_contents(data), name, len(data))
        return memoryview(data)[span[0]:span[1]] if span else None

    found = []
    for bank in banks:
        request = normalize_addon_path(bank)[0]
        own = level(bank)
        if own is None:
            continue
        if request.lower().startswith("dc:"):
            # An add-on's copy of a sub-level of the game's is the game's.
            if level(request[3:]) != own:
                found.append((request.lower(), own))
                continue
            request = request[3:]
        found.append((request.lower(), None))
    return found


@lru_cache(maxsize=64)
def _library_requests(manifest):
    """What the library made a bank from, by its record. None when it has no such bank."""
    record = _read_json(manifest)
    banks = ((record or {}).get("mission") or {}).get("banks")
    return _requests(banks, None) if banks else None


def bank_name(library, name, primary, banks, root):
    """The folder of the sound bank a mod's mission plays, from what its bank requests name.

    A bank takes the library's name only when the library made its own from the same requests, so a
    mod that changed nothing in it shares the library's and one that replaced its archives replaces
    it. Any other set of archives has a folder of its own, named by them: maps that open the same
    ones share it, and two that differ (one adds a bank, or has its own of the same name) never
    write one folder. The name does not follow the samples in common.bnk, so a mod's sound choices
    (tools/zero_mod_options.py) find the bank under it too."""
    requests = _requests(banks, root)
    if name.isascii():
        for folder in sorted(library.iterdir()) if library.is_dir() else ():
            if folder.name.lower() == name.lower() and _library_requests(folder / "sound.json") == requests:
                return folder.name
    digest = hashlib.sha256()
    for request, own in requests:
        text = request if own is None else request.rpartition("/")[2]
        digest.update(json.dumps([text, None if own is None else len(own)]).encode())
        digest.update(own or b"")
    plain = primary.lower() if primary.isascii() and primary.replace("_", "").isalnum() else "bank"
    return f"{plain}_{digest.hexdigest()[:16]}"


def shared_record(record):
    """A mod's sub-level without what belongs to one mission, which its own record (`<mission>.json`)
    has: what two maps that open the same archives write alike."""
    return {"sublevel": record["sublevel"], "map": None, "sides": [], "objects": record["objects"],
            "samples": record["samples"], "streams": [], "mission": {}, "classes": {},
            "world": {"regions": [], "emitters": [], "posts": {}, "materials": []}, "names": {}}


def _same_sounds(one, other):
    """Whether two records of a bank, the first a mod's (shared_record), name the same sounds."""
    one, other = _read_json(one), _read_json(other)
    return (one is not None and other is not None and one.get("map") is None and not one.get("classes")
            and all(one.get(key) == other.get(key) for key in ("objects", "samples")))


def _played_record(public, base, bank):
    """A mod's bank with what its missions play, for the Enhanced sound: every stream they open that
    is prepared, and who plays each sound (tools/enhance_audio.py's kinds). What the library's record
    of the bank says comes first, so what the mod left alone is treated as the library's was."""
    folder = public / "audio" / bank
    record = _read_json(folder / "sound.json")
    if record is None or record.get("map") is not None:
        return record
    missions = {path.stem: _read_json(path) or {} for path in sorted(folder.glob("*.json")) if path.name != "sound.json"}
    streams, names, classes, effects, emitters = set(), {}, {}, {}, []
    for script, own in [("", _read_json(base / "audio" / bank / "sound.json") or {}), *missions.items()]:
        mission = own.get("mission") or {}
        if script:
            streams.update(call[1] for call in mission.get("streamRequests") or mission.get("streams") or ())
        for key, name in (own.get("names") or {}).items():
            names.setdefault(key, name)
        classes.update({f"{script}/{name}": sounds for name, sounds in (own.get("classes") or {}).items()})
        effects.update({f"{script}/{key}": name for key, name in (mission.get("effects") or {}).items()})
        emitters.extend((own.get("world") or {}).get("emitters") or ())
    return {**record, "names": names, "classes": classes, "mission": {"effects": effects},
            "world": {**record["world"], "emitters": emitters},
            "streams": sorted(name for name in streams
                              if any((root / "audio/streams" / f"{name}.json").is_file() for root in (public, base)))}


def keep_streams(work, root, key, written):
    """Leave out of what step `key` wrote under `work` each stream that a step with a greater key has
    installed in `root`: steps end in any order, and one stream is always the same step's. `written`
    has the files of each step before this one. Call it under the lock the files are moved under."""
    from zero_mod_resume import _disk_name
    folder = "audio/streams/"
    mine = [path for path in (work / folder).glob("*") if path.is_file()]
    if not mine or not (root / folder).is_dir():
        return
    listed = {folder + path.name for path in (root / folder).iterdir()}

    def on_disk(rel):
        # Two spellings are one file where the disk says so, whatever its rules for letters.
        return rel if rel in listed else _disk_name(root, rel)
    owned = {on_disk(rel) for other, files in written if other > key for rel in files if rel.startswith(folder)}
    for path in mine:
        if (name := on_disk(folder + path.name)) and name in owned:
            path.unlink()


def bank_streams(audio, bank):
    manifest = _read_json(audio / bank / "sound.json") or {}
    return [name for name in manifest.get("streams", []) if isinstance(name, str) and name]


def _segment_length(index, key):
    offset, size, frames, rate = index["segments"][key]
    count = index.get("substreams", 1)
    block = index.get("substreamInterleave", 0) * count
    return offset, math.ceil(size / block) * block if count > 1 and block else size


def same_segments(mod_index, base_index, mod_bin, base_bin):
    """The keys of a stream's segments whose bytes and layout the mod left as the library has them."""
    if not all(isinstance(index, dict) and isinstance(index.get("segments"), dict)
               for index in (mod_index, base_index)):
        return set()
    layout = ("format", "channels", "substreams", "substreamInterleave")
    if any(mod_index.get(k) != base_index.get(k) for k in layout):
        return set()
    same = set()
    try:
        with mod_bin.open("rb") as mod, base_bin.open("rb") as base:
            for key, entry in mod_index["segments"].items():
                theirs = base_index["segments"].get(key)
                if theirs is None or list(entry)[1:] != list(theirs)[1:]:
                    continue
                at, length = _segment_length(mod_index, key)
                there, _ = _segment_length(base_index, key)
                mod.seek(at)
                base.seek(there)
                if length <= 0:
                    continue
                while length:
                    count = min(length, 1 << 20)
                    raw = mod.read(count)
                    if len(raw) != count or raw != base.read(count):
                        break
                    length -= count
                else:
                    same.add(key)
    except (OSError, KeyError, TypeError, ValueError, OverflowError):
        return set()
    return same


def keep_audio_pairs(root, base, same):
    """Keep an implicit index/data pair together, including in option overlays.

    Record which lines still match the library so a changed stream can safely
    share translated or Enhanced recordings. Matching IDs alone are insufficient.
    """
    audio = root / "audio"
    if not audio.is_dir():
        return
    for index in audio.glob("*/sound.json"):
        data = index.with_name("bank.bin")
        # A mod's missions keep their settings of a bank in records of their own beside it. A bank
        # that is otherwise the library's must not play over one an earlier mod replaced.
        if data in same and index not in same and _same_sounds(index, base / index.relative_to(root)):
            same.add(index)
        if data.is_file() and (index not in same or data not in same):
            same.difference_update((index, data))
    enhanced = (audio / "enhanced").is_dir()
    for index in (audio / "streams").glob("*.json"):
        data = index.with_suffix(".bin")
        if not data.is_file() or (index in same and data in same):
            continue
        same.difference_update((index, data))
        # Only voice packs need the comparison without an Enhanced encode.
        name = index.stem.lower()
        if not enhanced and not (name.endswith("_vo") or "_vo_" in name):
            continue
        original = base / index.relative_to(root)
        if not original.is_file():
            continue
        source = _read_json(index)
        shared = same_segments(source, _read_json(original), data, original.with_suffix(".bin"))
        if shared or (isinstance(source, dict) and "librarySegments" in source):
            source["librarySegments"] = sorted(shared)
            temp = index.with_suffix(".json.tmp")
            temp.write_text(json.dumps(source), encoding="utf-8")
            replace(temp, index)
    # File names and processing settings can remain identical after a new encode, whether the bank has the
    # files itself or shares them.
    for manifest in (audio / "enhanced").glob("*/manifest.json"):
        if manifest in same and (any(p.is_file() and p not in same for p in manifest.parent.rglob("*"))
                                 or any(p.is_file() and p not in same for p in shared_files(manifest))):
            same.remove(manifest)


def shared_files(manifest):
    """The places of the streams an Enhanced manifest names among those its folder's banks share."""
    data = _read_json(manifest)
    streams = data.get("streams") if isinstance(data, dict) else None
    for segments in streams.values() if isinstance(streams, dict) else ():
        for report in segments.values() if isinstance(segments, dict) else ():
            files = report.get("files") if isinstance(report, dict) else None
            for file in files.values() if isinstance(files, dict) else ():
                if isinstance(file, str):
                    yield manifest.parent.parent / file


def replaced_streams(public, base):
    """The stream names the mod's folder holds with bytes other than the library's."""
    names = set()
    folder, library = public / "audio" / "streams", base / "audio" / "streams"
    if not folder.is_dir():
        return names
    for index in folder.glob("*.json"):
        name = index.stem
        if not all(_same_file(folder / f"{name}{suffix}", library / f"{name}{suffix}") for suffix in (".json", ".bin")):
            names.add(name)
    return names


def _same_file(a, b):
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


def banks_to_make(public, base):
    """The banks whose Enhanced sound the mod needs: its own, and the library's that play a stream the
    mod replaced."""
    own = set(banks_in(public / "audio"))
    streams = replaced_streams(public, base)
    if streams:
        for bank in banks_in(base / "audio"):
            if bank not in own and streams & set(bank_streams(base / "audio", bank)):
                own.add(bank)
    return sorted(own)


def seed(public, base, work, banks):
    """The working folder: the banks and streams the run reads, the library's Enhanced sound to reuse,
    and the stream treatments the library was made with. Returns the stream session's folder."""
    audio, lib = work / "audio", base / "audio"
    mine = public / "audio"
    for bank in sorted(set(banks_in(lib)) | set(banks)):
        folder = mine / bank if (mine / bank / "sound.json").is_file() else lib / bank
        _link(folder / "bank.bin", audio / bank / "bank.bin")
        if folder.parent == mine and (record := _played_record(public, base, bank)) is not None:
            (audio / bank).mkdir(parents=True, exist_ok=True)
            (audio / bank / "sound.json").write_text(json.dumps(record), encoding="utf-8")
        else:
            _link(folder / "sound.json", audio / bank / "sound.json")
    for name in ("index.json",):
        _link(mine / name if (mine / name).is_file() else lib / name, audio / name)
    shell = Path("common") / "shell" / "shell.json"
    _link(public / shell if (public / shell).is_file() else base / shell, work / shell)

    streams = sorted({name for bank in banks for name in bank_streams(audio, bank)})
    replaced = replaced_streams(public, base)
    for name in streams:
        for suffix in (".json", ".bin"):
            own = mine / "streams" / f"{name}{suffix}"
            _link(own if own.is_file() else lib / "streams" / f"{name}{suffix}", audio / "streams" / f"{name}{suffix}")

    made = lib / "enhanced"
    out = audio / "enhanced"
    if (made / "samples").is_dir():
        for path in (made / "samples").iterdir():
            if path.is_file() and not path.name.startswith("."):
                _link(path, out / "samples" / path.name)
    settings = {}
    for name in streams:
        folder = made / "streams" / name
        if not folder.is_dir():
            continue
        keep = None
        if name in replaced:
            keep = same_segments(_read_json(audio / "streams" / f"{name}.json"), _read_json(lib / "streams" / f"{name}.json"),
                                 audio / "streams" / f"{name}.bin", lib / "streams" / f"{name}.bin")
        for record in folder.glob("*.json"):
            entry = _read_json(record)
            if not isinstance(entry, dict):
                continue
            settings.setdefault(name, [entry.get("kind"), entry.get("loop")])
            if keep is not None and record.stem not in keep:
                continue
            report = entry.get("report") or {}
            files = list((report.get("files") or {}).values())
            if all((made / f).is_file() for f in files):
                for f in files:
                    _link(made / f, out / f)
                _link(record, out / "streams" / name / record.name)
    session = work / ".locks" / "streams-mod"
    session.mkdir(parents=True, exist_ok=True)
    settings = {k: v for k, v in settings.items() if isinstance(v[0], str) and isinstance(v[1], bool)}
    (session / "streams.json").write_text(json.dumps(settings, sort_keys=True), encoding="utf-8")
    return session


def wanted(base):
    """Whether the library has Enhanced sound to go with (a library prepared without it, by the player's
    choice, gets none for its mods either)."""
    return (base / "audio" / "enhanced").is_dir()


def place_streams(made, library, banks, out):
    """Put the streams the banks' manifests name and the library does not play the same into `out`, once for all
    the banks: a battle looks there before it takes the library's. `made`: the working folder's Enhanced sound,
    whose streams all its banks share; `library`: the library's, where a bank of the mod's own plays the shared
    streams like any other."""
    same = {}

    def library_has(name, file):
        """Whether the library's file `name` is this very stream. Compared once for each file on the disk: a
        bank's link is the shared one, but one bank's copy can differ from another's of its size and time."""
        there = library / name
        try:
            info = there.stat()
        except OSError:
            return False
        key = file, info.st_dev, info.st_ino or name
        if key not in same:
            same[key] = _same_file(made / file, there)
        return same[key]

    for bank in banks:
        manifest = _read_json(made / bank / "manifest.json") or {}
        for segments in (manifest.get("streams") or {}).values():
            for report in segments.values():
                for file in (report.get("files") or {}).values():
                    # The library's file for the bank: its own where an older preparation put one there.
                    own = f"{bank}/{file}"
                    if library_has(own if (library / own).is_file() else file, file):
                        continue
                    if library_has(file, file):
                        # Only this bank's own file in the library differs. The shared one would be dropped as the
                        # library's (drop_library_copies), so this one bank gets the file in its own folder.
                        _link(made / file, made / own)
                    elif not (out / file).is_file():
                        _link(made / file, out / file)


def make(public, base, out, jobs, run_tool, env):
    """The mod's Enhanced sound: made in a working folder under the mod's `.locks` and each battle's
    folder moved to `out` (a step's products, installed into `public` after it). Returns the last tool
    run's result (a Ran), or None when the mod has no sound of its own."""
    banks = banks_to_make(public, base)
    if not banks:
        return None
    work = public / ".locks" / f"enhanced-sound-{os.getpid()}"
    rmtree(work, ignore_errors=True)
    try:
        session = seed(public, base, work, banks)
        env = dict(env, BFE_CONTENT_DIR=str(work), BFE_ENHANCE_MOD_SOUND="1")
        result = run_tool("enhance_audio.py", "--plan-streams", *banks, "--stream-session", session, env=env)
        if not result:
            return result
        for at, bank in enumerate(banks):
            result = run_tool("enhance_audio.py", bank, "--stream-session", session, "--jobs", jobs,
                              env=dict(env, BFE_STEP_PART=f"{at}/{len(banks)}"))
            if not result:
                return result
        place_streams(work / "audio" / "enhanced", base / "audio" / "enhanced", banks, out / "audio" / "enhanced")
        from zero_sound_health import ordinary_path

        def retire(folder):
            try:
                path = ordinary_path(public, Path("audio/enhanced") / folder)
            except FileNotFoundError:
                return
            rmtree(path)

        retire("streams")
        for bank in banks:
            made = work / "audio" / "enhanced" / bank
            if (made / "manifest.json").is_file():
                target = out / "audio" / "enhanced" / bank
                target.parent.mkdir(parents=True, exist_ok=True)
                replace(made, target)
                # What an earlier run left in the mod's folder for this battle goes: the new folder is whole.
                retire(bank)
        return result
    finally:
        rmtree(work, ignore_errors=True)
