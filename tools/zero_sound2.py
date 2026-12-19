"""Audio requests, graph bindings, room attenuation and class sounds for 2005."""

import json
import mmap
import re
import struct

from zero_addon import is_mod_run
from zero_hash import fnv1a
from zero_paths import atomic_write, child
from zero_retry import unlink
import zero_sound as sound
from zero_swbf2 import class_catalog, resolve_class


VOICE_VERSION = 1
VOICE_NAME = re.compile(r"[a-z0-9_]+_vo(?:_[a-z0-9_]+)?", re.ASCII | re.IGNORECASE)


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


def _voice_archive(path, names, folder=None):
    """Map one archive at a time. Its music alone can exceed half a gigabyte."""
    if not names or path.stat().st_size < 8:
        return {}
    with path.open("rb") as handle, mmap.mmap(handle.fileno(), 0, access=mmap.ACCESS_READ) as data:
        found = {}
        for name, stream in _voice_streams(data, names):
            if folder is not None:
                folder.mkdir(parents=True, exist_ok=True)
                sound.write_stream(data, stream, folder, name)
            found[fnv1a(name)] = name
        return found


def _voice_files(folder, names):
    files = (folder / f"{name}.{ext}" for name in names for ext in ("bin", "json"))
    return {path.name: path.stat().st_size for path in files}


def _prepare_language(game, audio, language, names, stock):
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
    for archive in ("global.lvl", "gal.lvl"):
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
            written.update(_voice_archive(local, stock[base], folder).values())
    for name in previous - written:
        for ext in ("json", "bin"):
            unlink(folder / f"{name}.{ext}", missing_ok=True)
    if written:
        ready = {**signature, "streams": sorted(written), "files": _voice_files(folder, sorted(written))}
        atomic_write(marker, json.dumps(ready, sort_keys=True).encode(), "voices", sync=True)


def prepare_voices(game, audio):
    """Optional dubbing from a 2005 installation, after the stock streams
    have been published. No mission's own sound files are changed."""
    if is_mod_run():
        return
    names = {fnv1a(p.stem): p.stem for p in sorted((audio / "streams").glob("*.json"))
             if VOICE_NAME.fullmatch(p.stem) and p.with_suffix(".bin").is_file()}
    stock = {}
    for language in ("de", "fr"):
        try:
            _prepare_language(game, audio, language, names, stock)
        except (OSError, ValueError, KeyError, TypeError, OverflowError, struct.error) as error:
            print(f"Optional {language} voices unavailable: {error}", flush=True)


def mission_audio(calls):
    mission = sound.read_mission_audio(calls, low_voice=False)
    opens = []
    mission.update(appendedStreams=[], streamRequests=[], scaledParameters=[], lowReinforcementsVo=[])
    for name, args in calls:
        if name == "OpenAudioStream" and len(args) >= 2:
            opens.append(args[1])
            mission["streamRequests"].append(args[:2])
        elif name == "AudioStreamAppendSegments" and len(args) >= 3:
            archive, stream, slot = args[:3]
            mission["streamRequests"].append([archive, stream])
            if type(slot) in (int, float) and 1 <= slot <= len(opens) and int(slot) == slot:
                mission["appendedStreams"].append([opens[int(slot) - 1], stream])
            else:
                mission.setdefault("unresolvedStreamAppends", []).append(list(args))
        elif name == "ScriptCB_SetDopplerFactor" and args:
            mission["dopplerFactor"] = args[0]
        elif name == "ScaleSoundParameter" and len(args) >= 3:
            mission["scaledParameters"].append(args[:3])
        elif name == "SetLowReinforcementsVoiceOver" and len(args) >= 4:
            mission["lowReinforcementsVo"].append(sound.low_voice_rule(args))
        elif name == "ScriptCB_EnableHeroMusic" and args:
            mission["enableHeroMusic"] = bool(args[0])
        elif name == "ScriptCB_EnableHeroVO" and args:
            mission["enableHeroVo"] = bool(args[0])
    return mission


_TSR_HASH_KEYS = {"Alliance", "Empire", "Republic", "CIS"}
CONFIG = {
    **sound.CONFIG,
    fnv1a("MaxPlaybackTime"): "MaxPlaybackTime",
    0x148F0D58: "SpaceAttenuations",
    fnv1a("Region"): "Region",
    fnv1a("Reinforcements"): "Reinforcements",
    fnv1a("Alliance"): "Alliance",
    fnv1a("Empire"): "Empire",
    fnv1a("Republic"): "Republic",
    fnv1a("CIS"): "CIS",
}


def _value(kind, key, index, raw):
    if (kind == "space" and key == "space" and index == 0) or key in _TSR_HASH_KEYS:
        return sound.hexname(struct.unpack("<I", raw)[0])
    return sound._config_value(kind, key, index, raw)


def config_objects(data, configs):
    objects = []
    for tag, start, end in configs:
        for kind, _, fields in sound._entries(data, start, end, tag, CONFIG, _value):
            obj = sound._object(kind, fields)
            if kind == "SoundParameterized":
                layers = []
                for key, _, children in fields:
                    if key != "Layer" or not children:
                        continue
                    layer = {k: sound._object(k, sub) if sub else values for k, values, sub in children
                             if k != "ParameterGraph"}
                    layer["ParameterGraphs"] = [values for k, values, _ in children if k == "ParameterGraph"]
                    layers.append(layer)
                if layers:
                    obj["Layer.children"] = layers
            elif kind == "Region":
                groups = [values[0] for key, values, _ in fields if key == "Group" and values]
                if groups:
                    obj["Groups"] = groups
            objects.append(obj)
    return objects


_SOUND_KEYS = set(sound.CLASS_SOUND_KEYS + sound.CLASS_SOUND_NUMBERS) | set("""
OnSound DeflectSound BoostSound TrickSound FlipSound Cockpit1stPersonSound Cockpit3rdPersonSound
WarmUpSound BarrelSound DamageEffectSound OpenSound CloseSound LockedSound SndHeroSpawned
SndHeroDefeated SndHeroKiller SoldierMusic RepMusic CisMusic VOSound WarmUpTime WarmUpSoundStartPitch
WarmUpSoundFadeInTime WarmUpSoundFadeOutTime BarrelSoundFadeInTime BarrelSoundFadeOutTime VOUnitType
""".split())
_LABELS = {f"{fnv1a(key):08x}": key for key in _SOUND_KEYS}


def class_sounds(_archives, known, sections, memo=None):
    catalog = class_catalog(sections, memo)
    result = {}
    for tag, classes in catalog.items():
        own = {}
        for ident, node in classes.items():
            groups = {}
            for key, value in node["props"]:
                label = _LABELS.get(key, key)
                if label in _SOUND_KEYS or any(fnv1a(w) in known for w in value.split()[:2]):
                    groups.setdefault(label, []).append(value)
            own[ident] = {key: values[0] if len(values) == 1 else values for key, values in groups.items()}
        for ident, node in classes.items():
            chain = resolve_class(tag, ident, catalog)
            merged = {}
            for parent in chain["parents"]:
                merged.update(own[parent.lower()])
            merged.update(own[ident])
            if merged:
                result.setdefault(node["name"], merged)
    return result
