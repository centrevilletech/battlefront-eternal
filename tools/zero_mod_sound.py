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

Each battle's `audio/enhanced/<bank>/` (its manifest and its files) then goes into the mod's folder;
the files the library holds byte for byte at the same place are dropped with the run's other copies
of library files, and the overlay takes them from the library again (rust/content/src/mods_overlay.rs).
"""

import json
import math
import os
import shutil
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


def bank_streams(audio, bank):
    manifest = _read_json(audio / bank / "sound.json") or {}
    return [name for name in manifest.get("streams", []) if isinstance(name, str) and name]


def _plain(value, sort=False):
    return json.dumps(value, sort_keys=sort)


def _later(one, other):
    """The same one of two different values, whichever comes first."""
    return max(one, other, key=lambda value: (_plain(value, True), _plain(value)))


def _union(one, other, choose=_later):
    """Both records' entries. A pair written alike stays as written."""
    if _plain(one) == _plain(other):
        return one
    return {key: choose(one[key], other[key]) if key in one and key in other else (one if key in one else other)[key]
            for key in sorted(one.keys() | other.keys())}


def _all_objects(one, other):
    """Both banks' sound objects by type and name. The battle finds what an object inherits only
    among those before it, and keeps the first of a name a bank repeats."""
    if _plain(one) == _plain(other):
        return one
    found = {}
    for objects in (one, other):
        own = {}
        for item in objects:
            name = item.get("Name")
            own.setdefault((str(item.get("type")), _plain(name), _plain(item, True) if name is None else ""), item)
        found = {**found, **{key: _later(found[key], item) if key in found else item for key, item in own.items()}}
    parents = {}
    for (kind, _, _), item in sorted(found.items(), key=lambda row: row[0]):
        for name in item["Name"] if isinstance(item.get("Name"), list) else [item.get("Name")]:
            parents.setdefault((kind, _plain(name)), item)

    def depth(key):
        seen, item = set(), found[key]
        while item is not None and id(item) not in seen:
            seen.add(id(item))
            item = parents.get((key[0], _plain(item["Inherit"]))) if item.get("Inherit") else None
        return len(seen)
    return [found[key] for key in sorted(found, key=lambda key: (depth(key), key))]


def _all_samples(one, one_pcm, other, other_pcm):
    """Both banks' samples and the bank that holds them. Two equal banks stay as they are, so one
    the library has is still found to be the library's."""
    if _plain(one) == _plain(other) and one_pcm == other_pcm:
        return one, one_pcm
    found = {}
    for samples, pcm in ((one, one_pcm), (other, other_pcm)):
        for ident, (offset, frames, rate) in samples.items():
            row = (frames, rate, bytes(pcm[offset:offset + frames * 2]))
            found[ident] = max(found.get(ident, row), row, key=lambda r: (r[0], r[2], _plain(r[1])))
    pcm, spans, samples = bytearray(), {}, {}
    for ident, (frames, rate, data) in sorted(found.items()):
        if data not in spans:
            spans[data] = len(pcm)
            pcm += data
            pcm += bytes(-len(pcm) % 4)
        samples[ident] = [spans[data], frames, rate]
    return samples, bytes(pcm)


def combine(one, one_pcm, other, other_pcm):
    """One sound record and bank with all that two missions' records of one sub-level hold.

    The result depends on neither the order of the two nor, for more of them, the order they are
    combined in: maps finish in any order, and a resumed preparation adds to what is there. Where
    two give one name different content, one is chosen by the content alone. The parts that describe
    a single battle (its map, armies, mission and world) are the greatest map ID's together."""
    one, other = (json.loads(_plain(record)) for record in (one, other))
    battle = lambda record: {key: record.get(key) for key in ("sublevel", "map", "sides", "mission", "world")}
    own = max(one, other, key=lambda record: (str(record.get("map")), _plain(battle(record), True), _plain(battle(record))))
    samples, pcm = _all_samples(one["samples"], one_pcm, other["samples"], other_pcm)
    return {**own,
            "objects": _all_objects(one["objects"], other["objects"]),
            "samples": samples,
            "streams": sorted(set(one["streams"]) | set(other["streams"])),
            "classes": _union(one["classes"], other["classes"], _union),
            "names": _union(one["names"], other["names"])}, pcm


def combine_with(folder, record, pcm):
    """`record` and `pcm` with the sound already in `folder`, if it holds any."""
    there = _read_json(folder / "sound.json")
    if there is None or not (folder / "bank.bin").is_file():
        return record, pcm
    return combine(there, (folder / "bank.bin").read_bytes(), record, pcm)


def _same_entry(one, other):
    try:
        return one.samefile(other)
    except OSError:
        return False


def settle(work, root, key, written):
    """Make what step `key` wrote under `work` independent of the order the steps end in, before it
    is moved into `root`. Call it under the lock the move is made under.

    A sound bank several maps play gets all their sounds. Of any other sound file (a stream, its
    index) the step with the greatest key keeps its own. `written` has each earlier step's files."""
    from zero_sound import write_bank, write_manifest
    audio = work / "audio"
    if not audio.is_dir():
        return
    for folder in sorted(p for p in audio.iterdir() if p.is_dir() and p.name not in SKIP_BANKS):
        target = root / "audio" / folder.name
        if not target.is_dir():
            continue
        # Maps can spell one bank in different letter case. Where the disk has one folder for them,
        # its name must not be that of the map that ended first.
        for path in target.parent.iterdir():
            if path.name.casefold() == folder.name.casefold() and path.name < folder.name and _same_entry(path, target):
                replace(path, target)
        if not all((folder / name).is_file() for name in ("sound.json", "bank.bin")) or all(
                _same_file(folder / name, target / name) for name in ("sound.json", "bank.bin")):
            continue
        record, pcm = combine_with(target, _read_json(folder / "sound.json"), (folder / "bank.bin").read_bytes())
        write_bank(folder / "bank.bin", pcm)
        write_manifest(folder / "sound.json", record)
    mine = {}
    for path in audio.rglob("*"):
        parts = path.relative_to(audio).parts
        if (path.is_file() and len(parts) > 1 and parts[0] != "enhanced"
                and (parts[0] == "streams" or parts[-1] not in ("sound.json", "bank.bin"))):
            mine[path.relative_to(work).as_posix()] = path
    folded = {}
    for rel in mine:
        folded.setdefault(rel.casefold(), []).append(rel)
    for other, files in written:
        if other <= key:
            continue
        for theirs in files:
            for rel in folded.get(theirs.casefold(), ()):
                if rel in mine and (rel == theirs or _same_entry(root / rel, root / theirs)):
                    mine.pop(rel).unlink()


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
    # File names and processing settings can remain identical after a new encode.
    for manifest in (audio / "enhanced").glob("*/manifest.json"):
        if manifest in same and any(p.is_file() and p not in same for p in manifest.parent.rglob("*")):
            same.remove(manifest)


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
        for name in ("sound.json", "bank.bin"):
            _link(folder / name, audio / bank / name)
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
        for bank in banks:
            made = work / "audio" / "enhanced" / bank
            if (made / "manifest.json").is_file():
                target = out / "audio" / "enhanced" / bank
                target.parent.mkdir(parents=True, exist_ok=True)
                replace(made, target)
                # What an earlier run left in the mod's folder for this battle goes: the new folder is whole.
                rmtree(public / "audio" / "enhanced" / bank, ignore_errors=True)
        return result
    finally:
        rmtree(work, ignore_errors=True)
