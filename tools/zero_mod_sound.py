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


def _segment_length(index, key):
    offset, size, frames, rate = index["segments"][key]
    count = index.get("substreams", 1)
    block = index.get("substreamInterleave", 0) * count
    return offset, math.ceil(size / block) * block if count > 1 and block else size


def same_segments(mod_index, base_index, mod_bin, base_bin):
    """The keys of a stream's segments whose bytes and layout the mod left as the library has them."""
    if not mod_index or not base_index:
        return set()
    layout = ("format", "channels", "substreams", "substreamInterleave")
    if any(mod_index.get(k) != base_index.get(k) for k in layout):
        return set()
    same = set()
    try:
        with mod_bin.open("rb") as mod, base_bin.open("rb") as base:
            for key, entry in (mod_index.get("segments") or {}).items():
                theirs = (base_index.get("segments") or {}).get(key)
                if theirs is None or list(entry)[1:] != list(theirs)[1:]:
                    continue
                at, length = _segment_length(mod_index, key)
                there, _ = _segment_length(base_index, key)
                mod.seek(at)
                base.seek(there)
                if mod.read(length) == base.read(length):
                    same.add(key)
    except (OSError, KeyError, TypeError, ValueError):
        return set()
    return same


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
        for bank in banks:
            result = run_tool("enhance_audio.py", bank, "--stream-session", session, "--jobs", jobs, env=env)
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
