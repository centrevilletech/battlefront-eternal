"""Optional battle voice streams from a second recording of the same game.

The original 2004 PC game keeps one pair of era archives in Sound. A player
with another edition can put that edition's pair in a language subfolder.
The 2005 game already uses language subfolders for its localized banks.
Keep both separate from mission files and from mod preparation.
"""

import json
import mmap
import re
import struct

from zero_addon import is_mod_run
from zero_hash import fnv1a
from zero_paths import atomic_write, child
from zero_retry import unlink
import zero_sound as sound


LANGUAGES = ("en", "de", "fr", "it", "es")
ERAS = ("cw", "gcw")
ERA_STREAMS = {era + suffix for era in ERAS for suffix in ("_vo", "_tac_vo")}
VOICE_VERSION = 1
VOICE_NAME = re.compile(r"[a-z0-9_]+_vo(?:_[a-z0-9_]+)?", re.ASCII | re.IGNORECASE)


def voice_sources(swbf2):
    if swbf2:
        return ("de", "fr"), ("global.lvl", "gal.lvl")
    return LANGUAGES, tuple(era + ".lvl" for era in ERAS)


def optional_archive(relative, swbf2):
    """A cut optional bank is skipped on its own. A cut original still stops preparation."""
    languages, archives = voice_sources(swbf2)
    parts = relative.as_posix().lower().split("/")
    return len(parts) == 3 and parts[0] == "sound" and parts[1] in languages and parts[2] in archives


def _voice_streams(data, names):
    """Match only named mono voice streams. A translation can have different
    offsets, rates and even fewer lines than the original."""
    if len(data) < 8 or data[:4] != b"ucfb" or struct.unpack_from("<I", data, 4)[0] > len(data) - 8:
        return
    for stream in sound.archive_contents(data)["streams"]:
        head = stream["head"]
        name = names.get(head.get("Name"))
        if (not name or not stream["data"] or head.get("Format") != sound.XBOX_ADPCM
                or head.get("NumChannels", 1) != 1 or head.get("NumSubstreams", 1) != 1):
            continue
        start, end = stream["data"]
        if not 0 <= start < end <= len(data):
            continue
        # Some localized archives have empty records with unusable sample rates.
        # Leave those IDs to the player's original stream.
        items = [s for s in stream["items"] if "offset" in s and 8000 <= s["rate"] <= 192000
                 and s["offset"] + s["size"] <= end - start and s["size"] % sound.ADPCM_BLOCK == 0
                 and 0 < s["frames"] <= s["size"] // sound.ADPCM_BLOCK * sound.ADPCM_FRAMES]
        if items:
            yield name, {**stream, "items": items}


def _voice_archive(path, names, folder=None, originals=None):
    """Map one archive at a time. Its music alone can exceed half a gigabyte."""
    if not names or path.stat().st_size < 8:
        return {}
    with path.open("rb") as handle, mmap.mmap(handle.fileno(), 0, access=mmap.ACCESS_READ) as data:
        found = {}
        for name, stream in _voice_streams(data, names):
            if originals is not None:
                # Keep the localized offsets even when only part of a stream matches.
                ids = originals.get(name, ())
                stream["items"] = [s for s in stream["items"] if s["id"] in ids]
                if not stream["items"]:
                    continue
                folder.mkdir(parents=True, exist_ok=True)
                sound.write_stream(data, stream, folder, name)
            found[name] = {s["id"] for s in stream["items"]}
        return found


def _voice_files(folder, names):
    files = (folder / f"{name}.{ext}" for name in names for ext in ("bin", "json"))
    return {path.name: path.stat().st_size for path in files}


def _prepare_language(game, audio, language, sources_to_check, names, stock):
    from zero_outputs2 import check_existing
    check_existing(audio / "voices", directory=True)
    folder = audio / "voices" / language
    check_existing(folder, directory=True)
    marker = folder / "ready.json"
    check_existing(marker, directory=False)
    try:
        old = json.loads(marker.read_bytes())
        previous = {n for n in old["streams"] if isinstance(n, str) and VOICE_NAME.fullmatch(n)}
    except (OSError, ValueError, TypeError, KeyError):
        old, previous = {}, set()
    sources = {}
    archives = []
    for archive in sources_to_check:
        base = child(game, "sound", archive)
        local = child(game, "sound", language, archive)
        if not base or not local or not base.is_file() or not local.is_file() or local.samefile(base):
            continue
        archives.append((base, local))
        sources[archive] = [[s.st_size, s.st_mtime_ns] for s in (base.stat(), local.stat())]
    signature = {"version": VOICE_VERSION, "sources": sources, "requested": sorted(names.values())}
    if archives and previous and old["streams"] == sorted(previous) and all(old.get(k) == v for k, v in signature.items()):
        try:
            if old.get("files") == _voice_files(folder, previous):
                return
        except FileNotFoundError:
            pass
    # The menu ignores a language being rebuilt. Publish readiness only after
    # every stream's data and its matching index are both in place.
    unlink(marker, missing_ok=True)
    written = set()
    for base, local in archives:
        if base not in stock:
            stock[base] = _voice_archive(base, names)
        if stock[base]:
            written.update(_voice_archive(local, names, folder, stock[base]))
    for name in previous - written:
        for ext in ("json", "bin"):
            unlink(folder / f"{name}.{ext}", missing_ok=True)
    if written:
        ready = {**signature, "streams": sorted(written), "files": _voice_files(folder, sorted(written))}
        atomic_write(marker, json.dumps(ready, sort_keys=True).encode(), "voices", sync=True)


def prepare_voices(game, audio, *, swbf2):
    """Refresh optional dubbing even on a run where every map was already prepared."""
    if is_mod_run():
        return
    languages, archives = voice_sources(swbf2)
    names = {fnv1a(p.stem): p.stem for p in sorted((audio / "streams").glob("*.json"))
             if (VOICE_NAME.fullmatch(p.stem) if swbf2 else p.stem in ERA_STREAMS) and p.with_suffix(".bin").is_file()}
    stock = {}
    for language in languages:
        try:
            _prepare_language(game, audio, language, archives, names, stock)
        except (OSError, ValueError, KeyError, TypeError, OverflowError, struct.error) as error:
            print(f"Optional {language} voices unavailable: {error}", flush=True)
