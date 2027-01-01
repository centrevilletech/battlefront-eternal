#!/usr/bin/env python3
"""Upscale a battle's sound for the enhanced mode: offline, local, repeatable.

    python3 -m venv .venv-audio
    .venv-audio/bin/pip install -r tools/requirements-audio.txt
    .venv-audio/bin/python tools/enhance_audio.py nab2cw [--jobs 8] [--only samples|streams]

Reads what tools/extract.py wrote under public/audio (the sub-level's samples
and the streams its mission opens) and writes public/audio/enhanced/ (also
gitignored): 48 kHz FLAC per sample, Ogg Opus per stream segment, music
upmixed to 5.1 and 7.1 beside its stereo, and manifest.json with every item's settings
and parity checks. The plain decodes stay as they are for the original mode.

Each sample or segment goes through:

1. Decode (16-bit PCM, or the streams' Xbox ADPCM, exactly as the game).
2. De-click (voice, music, ambience only: isolated spikes that return to the
   local trend; gunshots and blasts are left alone) and a gentle de-noise
   (spectral gating under a noise floor taken from the quietest frames, at
   most 6 dB, only where that floor is above -60 dBFS).
3. Resample to 48 kHz with soxr at very high quality (loops resampled as a
   loop, so they still join up).
4. Bandwidth extension for sources under 40 kHz (most samples are 22050 Hz):
   the top octave the source has is transposed up an octave in the STFT
   domain (magnitudes per frame, phases doubled, so transients and harmonics
   carry over) and laid in above the old band edge, its level following the
   spectral slope of the octave below, 3 dB under that line. Nothing is
   added below the old band edge.
5. A light EQ by kind (weapons a touch of presence, explosions a little more
   weight under 100 Hz, voice-over a high-pass and presence), then the level
   set back so the item's K-weighted energy equals the original's: the
   game's own gains do the mixing, so the balance between sounds stays as
   the game has it. An item whose peaks now pass full scale is stored lower
   and carries the gain to play it back at (playback_db).
6. Loops keep their length and join; a one-shot whose last 5 ms is still
   loud (cut off in the source) gets a 10 ms fade.
7. Written as 24-bit FLAC (samples) or Ogg Opus at transparent rates
   (streams: voice 96 kb/s, stereo 256, quad 320, 5.1 448, 7.1 576), with
   discrete channel mapping above two channels so the order holds.

A sample or a stream's segment is made once, in public/audio/enhanced/
samples/ or streams/<stream>/ (each with a .json of its settings and report).
The samples are hard-linked (or copied) into every sub-level's folder that
uses them. The streams stay where they are: a manifest names them
streams/<stream>/<file>, and a reader looks in the sub-level's own folder
first (an older preparation linked each one there) and then in the shared
one. The samples come from one bank and an era's voice-over is every one of
its battles', so the second battle of an era finds most of its sound done.

Parity checks compare each result with the original (both at 48 kHz): the
10 ms loudness envelopes must correlate at 0.98 or more (or, for a steady
sound, differ by 0.5 dB or less in the median frame), the average
spectrum below the old band edge must stay within 1.5 dB, and what was added
above it must stay under the budget step 4 sets. An item that fails is
marked "fallback" and the game plays its original.

Bandwidth extension uses a DSP method by default. tools/models/ (gitignored)
is where a locally run super-resolution model would go if one with a
suitable license is chosen; see docs/audio.md.
"""

import argparse
from collections import deque
from contextlib import contextmanager
import errno
import filecmp
import hashlib
import json
import math
import mmap
import os
import shutil
import struct
import subprocess
import sys
import threading
import time
import tempfile
import traceback
import uuid
import zlib
from concurrent.futures import FIRST_COMPLETED, ProcessPoolExecutor, wait as first_of
from concurrent.futures.process import BrokenProcessPool
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
from zero_family import is_swbf2  # noqa: E402
from zero_paths import PUBLIC as _PUBLIC, for_program, read_archive, write_text_lf  # noqa: E402
from zero_retry import replace, unlink  # noqa: E402
import zero_sound_health as health  # noqa: E402
PUBLIC = _PUBLIC / "audio"
OUT = PUBLIC / "enhanced"
RATE = 48000
VERSION = 1

import importlib  # noqa: E402
import importlib.util  # noqa: E402

_MISSING = [name for name in ("numpy", "soundfile", "soxr", "scipy") if importlib.util.find_spec(name) is None]
if _MISSING:  # pragma: no cover - optional dependencies
    print(f"enhance_audio needs the optional packages in tools/requirements-audio.txt (no {', '.join(_MISSING)})",
          file=sys.stderr)
    sys.exit(2)


class Later:
    """A module imported the first time something of it is used, which then takes this one's place
    in the tool's names. The service never uses numpy, scipy, soxr or soundfile itself, and a worker
    needs only what its items do: on Windows their first import is many seconds (each library file
    scanned once), paid by the service and every worker at its start before."""

    def __init__(self, module, name):
        self._module, self._name = module, name

    def __getattr__(self, attribute):
        module = importlib.import_module(self._module)
        globals()[self._name] = module
        return getattr(module, attribute)


np = Later("numpy", "np")
sf = Later("soundfile", "sf")
soxr = Later("soxr", "soxr")
signal = Later("scipy.signal", "signal")

sys.path.insert(0, str(Path(__file__).resolve().parent))
import zero_memory  # noqa: E402

zero_stft = Later("zero_stft", "zero_stft")


def decode_xbox_adpcm(raw, channels):
    """zero_sound.decode_xbox_adpcm, imported (with numpy) when the first segment is decoded."""
    from zero_sound import decode_xbox_adpcm as decode
    return decode(raw, channels)


def load_libraries():
    """Every library the items use, imported now: before a pool forks its workers (they then share
    them with this process), or to have a worker ready for any item."""
    for name in ("np", "sf", "soxr", "signal", "zero_stft"):
        value = globals()[name]
        if isinstance(value, Later):
            value.__getattr__("__name__")
    import zero_sound  # noqa: F401

# What one item needs while it is made, from measured peaks (2005 streams, 29 Nov 2026, the sound
# shaped a block of frames at a time): a worker's own interpreter and libraries; the chain's arrays
# per second of each channel at 48 kHz (a 191 s four-channel stream peaked at 0.93 GB once the 48 kHz
# originals were no longer kept beside the results); and a stereo music segment's surround signals
# per second (a 154 s track at 0.83 GB). Each a little over what was measured.
# Music without its surround copies, measured again 30 Nov 2026 (a 129 s stereo track 477 MB over an
# idle worker, 1.85 MB a channel-second; a 120 s four-channel map stream 581 MB, 1.21): music's
# chain holds more per channel-second than the rest, which the upmix's share used to cover.
ITEM_MB = 160
CHANNEL_SECOND_MB = 1.25
MUSIC_CHANNEL_SECOND_MB = 2.0
UPMIX_SECOND_MB = 2.5
# In a worker, what the item it is making waited for (seconds, another job's lock) and the encoder
# processes it started: reported with its result (made()) for the battle's line in the log. And the
# streams it published, each with the size and time it had when it was read back whole.
ITEM = {"lock": 0., "processes": 0, "verified": {}}

# A mod's own sound (BFE_ENHANCE_MOD_SOUND=1, set by tools/zero_mod2.py for a replacement mod's
# Enhanced sound): each item's band is measured first. One already at or above what this chain
# makes plays as the mod made it (no Enhanced file: its record says "as-made"); one at 40 kHz or
# more whose content stops short of that (a 22 kHz sound saved at 44.1 kHz) has its band extended
# from where it stops. The game's own sound never takes this path: a library's Enhanced sound is
# made exactly as before.
MOD_SOUND = os.environ.get("BFE_ENHANCE_MOD_SOUND", "0").strip() == "1"
# The top extend_bandwidth fills (19.5 kHz), less a tenth: a source whose content reaches it has
# nothing to gain from the chain.
AS_MADE_HZ = 0.9 * 19500
# Where a source's content stops: its average spectrum's last band within this many dB of its
# loudest band between 100 Hz and 4 kHz.
BAND_FLOOR_DB = 60.0
# The lowest stop taken for a band limit (a source made at 16 kHz or more and saved at a high rate).
NARROW_LEAST_HZ = 7000.0


def item_bytes(seconds, channels, music=False):
    """The memory an item of `seconds` and `channels` is planned to need while it is made."""
    mb = ITEM_MB + (MUSIC_CHANNEL_SECOND_MB if music else CHANNEL_SECOND_MB) * channels * max(0., seconds)
    if music and channels == 2 and SURROUND:
        mb += UPMIX_SECOND_MB * max(0., seconds)
    return int(mb * zero_memory.MB)


def segment_bytes(index, key, kind):
    """item_bytes for a stream segment, from its stream's index."""
    _, _, frames, rate = index["segments"][key]
    count = max(1, index.get("substreams", 1))
    seconds = (frames // count if is_swbf2() else frames) / rate if rate > 0 else 0.
    return item_bytes(seconds, index["channels"] * count, kind == "music")


class StreamFiles:
    """The streams' .bin files, each mapped once when first asked for (a segment's bytes are a
    slice of it); closed when done."""

    def __init__(self, folder):
        self.folder = folder
        self.open = {}

    def __enter__(self):
        return self

    def __getitem__(self, name):
        if name not in self.open:
            with (self.folder / f"{name}.bin").open("rb") as handle:
                size = os.fstat(handle.fileno()).st_size
                self.open[name] = mmap.mmap(handle.fileno(), 0, access=mmap.ACCESS_READ) if size else b""
        return self.open[name]

    def __exit__(self, *_):
        for data in self.open.values():
            if isinstance(data, mmap.mmap):
                data.close()
        self.open.clear()

# --- kinds -------------------------------------------------------------------

# The buses and groups of the sounds that use a sample say what it is.
BUS_KIND = {
    "0xaebbad4d": "ambience",  # ambience
    "0x3b13aa4b": "voice",  # voiceover
    "0x4d9942af": "music",  # ingamemusic
    "0x9f9c4fd4": "music",
}
GROUP_KIND = {
    "0x3f7baeb6": "weapons",  # weapons
    "0x399bf05d": "weapons",  # ordnance
    "0xdd9abb6e": "ambience",  # ambientenv
}
WORD_KIND = (
    ("_exp", "explosions"),
    ("explosion", "explosions"),
    ("chatter", "voice"),
    ("_vo", "voice"),
    ("step", "foley"),
    ("foley", "foley"),
    ("_mvt_", "foley"),
    ("equip", "foley"),
    ("reload", "foley"),
    ("fire", "weapons"),
    ("_ord", "weapons"),
    ("shell_", "interface"),
    ("zoom", "interface"),
    ("amb", "ambience"),
)

# Per kind: EQ (high-pass Hz, then (type, Hz, dB, Q) bells and shelves),
# whether to de-click, and how much bandwidth extension (dB re the slope).
KINDS = {
    "weapons": {"hp": 25, "eq": [("bell", 3200, 1.0, 0.8)], "declick": False, "extend": -3},
    "explosions": {"hp": 18, "eq": [("lowshelf", 100, 1.5, 0.7)], "declick": False, "extend": -3},
    "foley": {"hp": 40, "eq": [], "declick": False, "extend": -3},
    "voice": {"hp": 80, "eq": [("bell", 3000, 1.0, 0.9)], "declick": True, "extend": -6},
    "ambience": {"hp": 20, "eq": [], "declick": True, "extend": -4},
    "music": {"hp": 18, "eq": [], "declick": True, "extend": -6},
    "interface": {"hp": 30, "eq": [], "declick": False, "extend": -4},
    "effects": {"hp": 25, "eq": [], "declick": False, "extend": -3},
}


# What a class's sound key says a sound is.
KEY_KIND = {
    "FireSound": "weapons", "FireEmptySound": "weapons", "ReloadSound": "foley", "WeaponChangeSound": "foley",
    "OverheatSound": "weapons", "ChargeSound": "weapons", "FireLoopSound": "weapons", "OrdnanceSound": "weapons",
    "CollisionSound": "weapons", "edc6251a": "foley", "SoundProperty": "explosions", "JumpSound": "foley",
    "LandSound": "foley", "RollSound": "foley", "SquatSound": "foley", "ProneSound": "foley", "StandSound": "foley",
    "HurtSound": "voice", "DeathSound": "voice", "FleeSound": "voice", "Footstep0Sound": "foley",
    "Footstep1Sound": "foley", "Footstep2Sound": "foley", "PowerupSound": "effects", "AmbientSound": "ambience",
    "Ambient2Sound": "ambience",
}


def sample_kinds(manifest):
    """Each sample id's kind (what plays it: a weapon's fire, an explosion,
    foley, voice, ambience, the interface) and whether any sound loops it."""
    from zero_hash import fnv1a

    names = manifest.get("names", {})
    by_type = {}
    for o in manifest["objects"]:
        # A block can declare Name more than once (the GCW battles have one):
        # it answers to each of them.
        for name in o.get("Name") if isinstance(o.get("Name"), list) else [o.get("Name")]:
            by_type.setdefault(o["type"], {})[name] = o
    key = lambda name: "0x%08x" % fnv1a(name)

    def inherited(obj, field):
        seen = set()
        while obj is not None and id(obj) not in seen:
            seen.add(id(obj))
            if field in obj:
                return obj[field]
            obj = by_type.get("SoundProperties", {}).get(obj.get("Inherit"))
        return None

    # Sound name -> kind, from who plays it.
    sound_kind = {}

    def claim(sound, kind, depth=0):
        if not sound or depth > 4 or sound in sound_kind:
            return
        sound_kind[sound] = kind
        for kind_name in ("SoundLayered", "SoundParameterized"):
            obj = by_type.get(kind_name, {}).get(sound)
            if obj:
                for layer in obj.get("Layer", []) or []:
                    if len(layer) > 1:
                        claim(layer[1], kind, depth + 1)
                if obj.get("SoundLayered"):
                    claim(obj["SoundLayered"], kind, depth + 1)

    for props in manifest.get("classes", {}).values():
        for k, value in props.items():
            if k in KEY_KIND and isinstance(value, str) and value.split():
                claim(key(value.split()[0]), KEY_KIND[k])
    for entry in by_type.get("FoleyFXSoldier", {}).values():
        for k, v in entry.items():
            if k not in ("type", "Name", "Class") and isinstance(v, str):
                claim(v, "foley")
    for emitter in manifest.get("world", {}).get("emitters", []):
        claim(key(emitter["props"].get("Sound", "")), "ambience")
    for name in (manifest.get("mission", {}).get("effects") or {}).values():
        claim(key(name), "interface")

    kinds = {}
    loops = set()
    for name, obj in by_type.get("SoundProperties", {}).items():
        label = names.get(name, "")
        bus = inherited(obj, "Bus")
        group = inherited(obj, "Group")
        kind = sound_kind.get(name) or BUS_KIND.get(bus) or GROUP_KIND.get(group)
        if not kind:
            for word, k in WORD_KIND:
                if word in label.lower():
                    kind = k
                    break
        looping = (inherited(obj, "Looping") or 0) > 0
        for entry in inherited(obj, "SampleList") or []:
            sid = entry[0]
            if kind and sid not in kinds:
                kinds[sid] = kind
            if looping:
                loops.add(sid)
    return kinds, loops


def battle_sample_choices():
    """Keep each battle's request when a sample needs more than one treatment."""
    requests = {}
    conflicts = set()
    for path in sorted(PUBLIC.glob("*/sound.json")):
        bank = path.parent.name
        if bank == "shell":
            continue
        try:
            manifest = json.loads(path.read_bytes())
            kinds, loops = sample_kinds(manifest)
            choices = {sid: [bank, offset, frames, rate, kinds.get(sid, "effects"), sid in loops]
                       for sid, (offset, frames, rate) in manifest["samples"].items()}
        except (OSError, ValueError, LookupError, TypeError, AttributeError) as error:
            print(f"Could not read sound treatments in {path}: {error}")
            continue
        for sid, request in choices.items():
            banks = requests.setdefault(sid, {})
            if banks and next(iter(banks.values()))[-2:] != request[-2:]:
                conflicts.add(sid)
            banks[bank] = request
    return {sid: requests[sid] for sid in sorted(conflicts)}


def shared_sample_choices():
    """Resolve conflicting treatments in the same order as a serial preparation."""
    if not is_swbf2():
        return battle_sample_choices()
    catalog = PUBLIC.parent / "common" / "shell" / "shell.json"
    maps = json.loads(catalog.read_bytes()).get("maps", []) if catalog.is_file() else []
    rank = {row["id"]: i for i, row in enumerate(maps)}
    index = PUBLIC / "index.json"
    missions = json.loads(index.read_bytes()).get("missions", {}) if index.is_file() else {}
    first = {}
    for mission, bank in sorted(missions.items()):
        first.setdefault(bank, mission)
    winners, conflicts, looped = {}, set(), set()
    for path in sorted(PUBLIC.glob("*/sound.json")):
        bank = path.parent.name
        if bank == "shell":
            continue
        try:
            manifest = json.loads(path.read_bytes())
            world = manifest.get("map", bank)
            kinds, loops = sample_kinds(manifest)
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
            print(f"Could not read sound treatments in {path}: {error}")
            continue
        order = (rank.get(world, len(rank)), world, first.get(bank, bank), bank)
        looped.update(loops)
        for sid, span in manifest.get("samples", {}).items():
            choice = [bank, *span, kinds.get(sid, "effects"), sid in loops]
            previous = winners.get(sid)
            if previous and previous[1][-2:] != choice[-2:]:
                conflicts.add(sid)
            if previous is None or order > previous[0]:
                winners[sid] = order, choice
    choices = {sid: winners[sid][1] for sid in sorted(conflicts)}
    if is_swbf2():
        # Loop-safe processing preserves the endpoints for any battle that repeats the sample.
        for sid in choices.keys() & looped:
            choices[sid][-1] = True
    return choices


def session_sample_choices(session):
    if session is None:
        return shared_sample_choices()
    path = session / "samples.json"
    with segment_lock(OUT, "", "sample-choices", path=session / "samples.lock"):
        if path.is_file():
            return json.loads(path.read_bytes())
        choices = shared_sample_choices()
        # A newly installed battle can change the winner for existing battles.
        repair_samples(choices)
        write_json(path, choices)
        return choices


def chosen_sample(sid, choice, *, variant=False, opened=None):
    """The job that makes one sample: its sound read from its bank. `opened` keeps the last banks open between
    calls ({bank: file}, closed by its owner): the check of a library's samples reads some seventeen thousand
    of them from thirty banks, and opening the bank for each was most of its time on Windows."""
    bank, offset, frames, rate, kind, loop = choice
    if opened is None:
        with (PUBLIC / bank / "bank.bin").open("rb") as handle:
            handle.seek(offset)
            pcm = handle.read(frames * 2)
    else:
        handle = opened.get(bank)
        if handle is None:
            if len(opened) >= 4:
                for other in opened.values():
                    other.close()
                opened.clear()
            handle = opened[bank] = (PUBLIC / bank / "bank.bin").open("rb")
        handle.seek(offset)
        pcm = handle.read(frames * 2)
    if len(pcm) != frames * 2:
        raise ValueError(f"Incomplete prepared sample {sid} in {bank}")
    digest = hashlib.sha256(struct.pack("<I", rate) + pcm).hexdigest()
    job = (sid, pcm, rate, kind, loop, str(OUT), digest)
    if variant:
        return (*job, f"{sid}-{kind}-{'loop' if loop else 'once'}-{digest}")
    return job


# --- DSP ---------------------------------------------------------------------

def k_weight(rate):
    """BS.1770 K-weighting as two biquads (as libebur128 designs them;
    Copyright (c) 2011 Jan Kokemüller, MIT; see THIRD-PARTY-NOTICES.md)."""
    f0, G, Q = 1681.974450955533, 3.999843853973347, 0.7071752369554196
    K = math.tan(math.pi * f0 / rate)
    Vh = 10 ** (G / 20)
    Vb = Vh ** 0.4996667741545416
    a0 = 1 + K / Q + K * K
    pre_b = [(Vh + Vb * K / Q + K * K) / a0, 2 * (K * K - Vh) / a0, (Vh - Vb * K / Q + K * K) / a0]
    pre_a = [1, 2 * (K * K - 1) / a0, (1 - K / Q + K * K) / a0]
    f0, Q = 38.13547087602444, 0.5003270373238773
    K = math.tan(math.pi * f0 / rate)
    a0 = 1 + K / Q + K * K
    rlb_b = [1, -2, 1]
    rlb_a = [1, 2 * (K * K - 1) / a0, (1 - K / Q + K * K) / a0]
    return (pre_b, pre_a), (rlb_b, rlb_a)


def k_energy(x, rate):
    """Mean K-weighted power over the whole signal (channels summed)."""
    x = np.atleast_2d(x)
    (pb, pa), (rb, ra) = k_weight(rate)
    total = 0.0
    for ch in x:
        y = signal.lfilter(rb, ra, signal.lfilter(pb, pa, ch))
        total += float(np.mean(np.multiply(y, y, out=y)))
    return total


def resample(x, src, dst, loop):
    """soxr VHQ; a loop is resampled as a loop (wrapped so it joins up)."""
    if src == dst:
        return x.copy()
    if not loop or (len(x) < 64 and not is_swbf2()):
        return soxr.resample(x, src, dst, quality="VHQ")
    pad = min(len(x), int(0.05 * src))
    wrapped = np.concatenate([x[-pad:], x, x[:pad]])
    y = soxr.resample(wrapped, src, dst, quality="VHQ")
    start = int(round(pad * dst / src))
    n = int(round(len(x) * dst / src))
    return y[start:start + n]


def declick(x):
    """Replace isolated spikes (1-3 samples that leave and rejoin the local
    trend) by interpolation. Returns the signal and how many were fixed."""
    if len(x) < 32:
        return x, 0
    d2 = np.abs(np.diff(x, 2))
    med = signal.medfilt(np.abs(np.diff(x)), 63) + 1e-6
    spikes = np.where(d2 > 12 * med[:-1])[0] + 1
    spikes = spikes[(spikes >= 4) & (spikes <= len(x) - 5)]
    y = x.copy()
    if not spikes.size:
        return y, 0
    # Every candidate at once, a row each: the three samples before it and the three after (from the
    # signal as it came, so one fix never feeds the next), each row's mean and spread reduced as
    # the six-sample slices were one at a time, to the same numbers.
    before = x[spikes[:, None] + np.arange(-3, 0)]
    after = x[spikes[:, None] + np.arange(1, 4)]
    trend = (before.mean(axis=1) + after.mean(axis=1)) / 2
    spread = np.concatenate([before, after], axis=1).std(axis=1)
    keep = np.abs(x[spikes] - trend) > 8 * (spread + 1e-6)
    y[spikes[keep]] = trend[keep]
    return y, int(keep.sum())


def denoise(x, rate):
    """Gentle spectral gating: a floor from the quietest 10% of frames;
    bins near it come down by up to 6 dB. Skipped when the floor is low."""
    n = 1024
    if len(x) < n * 4:
        return x, 0.0
    # The spectrum a block of frames at a time (tools/zero_stft.py), twice: the levels first, then the
    # gains. The same numbers as one whole spectrum, in a fraction of the memory.
    plan = zero_stft.Plan(x, n, n * 3 // 4)
    frame_power = np.empty(plan.count)
    for a, Z in plan.blocks():
        mag = np.abs(Z)
        frame_power[a:a + Z.shape[1]] = (mag ** 2).mean(axis=0)
    # Only where there is noise to find: the quiet frames well under the
    # sound (a steady loop's quiet frames are the sound itself).
    if 10 * np.log10((np.percentile(frame_power, 95) + 1e-20) / (np.percentile(frame_power, 10) + 1e-20)) < 30:
        return x, 0.0
    quiet = frame_power <= np.percentile(frame_power, 10)
    # The quiet frames' magnitudes, laid out as the whole spectrum's selection is (bins by frames, frames
    # apart in memory), so their mean adds them up in the same order.
    picked = np.empty((plan.bins, int(quiet.sum())), order="F")
    taken = 0
    for a, Z in plan.blocks():
        chosen = quiet[a:a + Z.shape[1]]
        if chosen.any():
            mag = np.abs(Z[:, chosen])
            picked[:, taken:taken + mag.shape[1]] = mag
            taken += mag.shape[1]
    floor = picked.mean(axis=1, keepdims=True) + 1e-12
    del picked
    floor_db = 10 * np.log10(float((floor ** 2).mean()) * 2 / n + 1e-20)
    if floor_db < -60:
        return x, 0.0
    out = zero_stft.Overlap(plan.count, n, n * 3 // 4)
    state = np.zeros((plan.bins, 1))
    for a, Z in plan.blocks():
        snr = np.abs(Z) / floor
        gain = np.clip((snr - 1.0) / 3.0, 10 ** (-6 / 20), 1.0)
        gain, state = signal.lfilter([0.3], [1, -0.7], gain, axis=1, zi=state)
        out.add(a, Z * gain)
    return out.result()[: len(x)], floor_db


def extend_bandwidth(y, rate, edge, level_db):
    """Lay an octave above `edge` (Hz), transposed up from the octave below
    it, following that octave's spectral slope, level_db under the line."""
    n = 2048
    hop = 512
    if len(y) < n:
        return y, 0.0
    bins = n // 2 + 1
    df = rate / n
    k_edge = int(edge / df)
    k_low = k_edge // 2
    k_top = min(2 * k_edge, int(19500 / df), bins - 1)
    if k_top <= k_edge + 4:
        return y, 0.0
    # A block of frames at a time (tools/zero_stft.py): every frame's new octave follows from that
    # frame alone.
    plan = zero_stft.Plan(y, n, n - hop, boundary="even")
    synthesis = zero_stft.Overlap(plan.count, n, n - hop)
    # A short ramp in at the edge so the seam doesn't show.
    ramp = np.clip((np.arange(bins) - k_edge) / 6.0, 0, 1)[:, None]
    # Every new bin at once (the same arithmetic, bin by bin, as one at a time): k's source sits at
    # k / 2, between bins k0 and k1, and only the source octave's bins are looked at.
    k = np.arange(k_edge, k_top)
    k0 = (k / 2).astype(int)
    frac = (k / 2 - k0)[:, None]
    k1 = np.minimum(k0 + 1, bins - 1)
    first = min(k_low, int(k0[0]))
    last = max(k_edge, int(k1[-1]) + 1)
    for a, Z in plan.blocks():
        mag = np.abs(Z[first:last])
        phase = np.angle(Z[first:last])
        out = np.zeros_like(Z)
        # The source octave's slope per frame, in dB per octave, from two halves.
        lo = mag[k_low - first:(k_low + k_edge) // 2 - first].mean(axis=0) + 1e-12
        hi = mag[(k_low + k_edge) // 2 - first:k_edge - first].mean(axis=0) + 1e-12
        slope = np.clip(20 * np.log10(hi / lo) / 0.5, -24, -3)  # dB per octave
        m = mag[k0 - first] * (1 - frac) + mag[k1 - first] * frac
        ph = 2 * phase[k0 - first]
        # The source bin sits an octave below: one octave up the slope says
        # `slope` dB quieter, and the conservative offset takes more off.
        gain = 10 ** ((slope + level_db) / 20)
        out[k_edge:k_top] = m * gain * np.exp(1j * ph)
        out *= ramp
        synthesis.add(a, out)
    add = synthesis.result()
    add = add[: len(y)]
    if len(add) < len(y):
        add = np.pad(add, (0, len(y) - len(add)))
    added = float(np.mean(add ** 2)) / (float(np.mean(y ** 2)) + 1e-20)
    return y + add, 10 * math.log10(added + 1e-20)


def biquad(kind, f0, gain_db, q, rate):
    A = 10 ** (gain_db / 40)
    w = 2 * math.pi * f0 / rate
    alpha = math.sin(w) / (2 * q)
    c = math.cos(w)
    if kind == "bell":
        b = [1 + alpha * A, -2 * c, 1 - alpha * A]
        a = [1 + alpha / A, -2 * c, 1 - alpha / A]
    elif kind == "lowshelf":
        sq = 2 * math.sqrt(A) * alpha
        b = [A * ((A + 1) - (A - 1) * c + sq), 2 * A * ((A - 1) - (A + 1) * c), A * ((A + 1) - (A - 1) * c - sq)]
        a = [(A + 1) + (A - 1) * c + sq, -2 * ((A - 1) + (A + 1) * c), (A + 1) + (A - 1) * c - sq]
    else:
        raise ValueError(kind)
    return np.array(b) / a[0], np.array(a) / a[0]


def equalize(y, kind, rate):
    spec = KINDS.get(kind, KINDS["effects"])
    sos = signal.butter(2, spec["hp"], "highpass", fs=rate, output="sos")
    y = signal.sosfilt(sos, y)
    for band in spec["eq"]:
        b, a = biquad(*band, rate)
        y = signal.lfilter(b, a, y)
    return y


def fix_tail(y, loop, rate):
    """A one-shot cut off in the source (its last 5 ms still loud) gets a
    10 ms fade instead of a click."""
    if loop or len(y) < rate // 50:
        return y, False
    tail = y[-int(0.005 * rate):]
    peak = np.max(np.abs(y)) + 1e-12
    if np.sqrt(np.mean(tail ** 2)) < 0.02 * peak:
        return y, False
    n = int(0.01 * rate)
    y = y.copy()
    y[-n:] *= 0.5 + 0.5 * np.cos(np.linspace(0, math.pi, n))
    return y, True


def envelope_db(x, rate):
    hop = int(0.01 * rate)
    n = len(x) // hop
    if n < 2:
        return np.array([20 * math.log10(np.sqrt(np.mean(x ** 2)) + 1e-9)])
    frames = x[: n * hop].reshape(n, hop)
    return 10 * np.log10(np.mean(frames ** 2, axis=1) + 1e-12)


def parity(ref, out, rate, edge, faded=False):
    """How far the result strays from the original (both at `rate`). A tail
    faded on purpose (fix_tail) isn't counted against it."""
    n = min(len(ref), len(out))
    if faded:
        n -= int(0.02 * rate)
    ref, out = ref[:n], out[:n]
    er = envelope_db(ref, rate)
    eo = envelope_db(out, rate)
    loud = er > er.max() - 30
    corr = 1.0
    if loud.sum() > 2 and np.std(er[loud]) > 1e-6 and np.std(eo[loud]) > 1e-6:
        corr = float(np.corrcoef(er[loud], eo[loud])[0, 1])
    # A steady sound's envelope barely moves, so its correlation says
    # little: what counts there is how far the levels moved.
    drift = float(np.median(np.abs(er[loud] - eo[loud]))) if loud.any() else 0.0
    m = min(4096, 1 << int(math.log2(max(n, 256))))
    fr, pr = signal.welch(ref, rate, nperseg=m)
    _, po = signal.welch(out, rate, nperseg=m)
    # The average spectrum's change below the old band edge, weighted by the
    # original's energy and leaving out bands 50 dB under its loudest (where
    # a change is inaudible and the ratio is noise).
    band = (fr > 100) & (fr < min(edge, 10000))
    spec = 0.0
    if band.any() and pr[band].max() > 0:
        p = pr[band]
        keep = p > p.max() * 1e-5
        diff = np.abs(10 * np.log10((po[band][keep] + 1e-20) / (p[keep] + 1e-20)))
        spec = float(np.sum(diff * p[keep]) / np.sum(p[keep]))
    return {"envelope": round(corr, 4), "drift_db": round(drift, 2), "spectrum_db": round(spec, 2)}


class Int16Channels:
    """A stream segment's 16-bit channels for enhance, each turned into floats (sample / 32768, as
    the whole array did) only when its turn comes: one channel's floats in memory, not all."""

    def __init__(self, channels):
        self.channels = channels

    def __len__(self):
        return len(self.channels)

    def __iter__(self):
        for channel in self.channels:
            yield np.asarray(channel, dtype=np.float64) / 32768


def source_band(x, rate):
    """Where a source's content stops (Hz): the last frequency at which its average spectrum (Welch,
    every channel's power summed, smoothed over about 250 Hz) stands within BAND_FLOOR_DB of its
    loudest point between 100 Hz and 4 kHz. None when it is too short to tell (under 1024 frames)
    or silent."""
    rows = x if isinstance(x, Int16Channels) else np.atleast_2d(np.asarray(x, dtype=np.float64))
    total, freqs = None, None
    for ch in rows:
        if len(ch) < 1024:
            return None
        m = min(4096, 1 << int(math.log2(len(ch))))
        freqs, power = signal.welch(ch, rate, nperseg=m)
        total = power if total is None else total + power
    if total is None:
        return None
    width = max(1, int(round(250 / (freqs[1] - freqs[0]))))
    smooth = np.convolve(total, np.ones(width) / width, mode="same")
    near = (freqs >= 100) & (freqs <= 4000)
    if not near.any():
        return None
    loudest = float(smooth[near].max())
    if loudest <= 0:
        return None
    above = np.nonzero(smooth >= loudest * 10 ** (-BAND_FLOOR_DB / 10))[0]
    return float(freqs[above[-1]]) if above.size else None


def as_made(rate, band):
    """A mod's source already at or above what the chain makes: 40 kHz or more (the chain adds no
    band to it) with content up to AS_MADE_HZ."""
    return band is not None and rate >= 40000 and band >= AS_MADE_HZ


def as_made_report(kind, loop, rate, band):
    """The record of a mod's item that plays as the mod made it: no Enhanced file, so the game plays
    the original (fallback), with what was measured."""
    return {"rate": RATE, "frames": 0, "source_rate": rate, "kind": kind, "loop": loop, "fallback": True,
            "reason": "as-made", "source_band_hz": round(band)}


def enhance(x, rate, kind, loop, *, extension=True, band=None):
    """One mono or multichannel signal (channels first) through the chain. band: a mod's source's
    measured band (source_band, MOD_SOUND only); at 40 kHz or more its extension starts there."""
    if not isinstance(x, Int16Channels):
        x = np.atleast_2d(np.asarray(x, dtype=np.float64))
    spec = KINDS.get(kind, KINDS["effects"])
    notes = {"declicked": 0, "noise_floor_db": None, "extended_db": None, "faded": False}
    # Each channel's result goes straight into its row (the same numbers np.array of a list of them
    # gave, without the list and the array side by side). The original at 48 kHz is not kept beside
    # them: its K-weighted energy is summed channel by channel in their order, as k_energy sums the
    # rows of the whole, and the parity check makes each channel's copy again when its turn comes.
    chans = None
    e0 = 0.0
    edge = 0.48 * rate
    # A mod's high-rate source whose content stops short is extended from where it stops; one that
    # stops under NARROW_LEAST_HZ is taken for a sound that simply has little treble, as the chain
    # takes any source at 40 kHz or more.
    narrow = band is not None and rate >= 40000 and NARROW_LEAST_HZ <= band < AS_MADE_HZ
    if narrow:
        edge = band
        notes["source_band_hz"] = round(band)
    for row, ch in enumerate(x):
        ref48 = resample(ch, rate, RATE, loop)
        e0 += k_energy(ref48, RATE)
        del ref48
        if spec["declick"]:
            ch, fixed = declick(ch)
            notes["declicked"] += fixed
        # A loop is processed as a loop: wrapped round on both sides so the
        # filters see its end before its start, then cut back, so it still
        # joins without a click.
        wrap = min(len(ch), int(0.25 * rate)) if loop else 0
        work = np.concatenate([ch[len(ch) - wrap:], ch, ch[:wrap]]) if wrap else ch
        work, floor = denoise(work, rate)
        if floor:
            notes["noise_floor_db"] = round(floor, 1)
        ch = work[wrap:wrap + len(ch)] if wrap else work
        y = resample(ch, rate, RATE, loop)
        del ch, work  # the source-rate copies, before the 48 kHz stage makes its own
        n48 = len(y)
        wrap48 = min(n48, int(0.25 * RATE)) if loop else 0
        if wrap48:
            y = np.concatenate([y[n48 - wrap48:], y, y[:wrap48]])
        # Too short to see a spectrum (under ~90 ms): left as it is.
        if extension and (rate < 40000 or narrow) and len(y) >= 4096:
            y, added = extend_bandwidth(y, RATE, edge, spec["extend"])
            notes["extended_db"] = round(added, 1)
        y = equalize(y, kind, RATE)
        if wrap48:
            y = y[wrap48:wrap48 + n48]
        y, faded = fix_tail(y, loop, RATE)
        notes["faded"] = notes["faded"] or faded
        if chans is None:
            chans = np.empty((len(x), len(y)), dtype=y.dtype)
        chans[row] = y
        del y  # in its row now: not held through the next channel's work
    y = chans
    del chans
    # Back to the original's K-weighted energy: the game's gains mix it.
    e1 = k_energy(y, RATE)
    gain = math.sqrt(e0 / e1) if e1 > 0 and e0 > 0 else 1.0
    y *= gain
    checks = [parity(resample(ch, rate, RATE, loop), y[row], RATE, edge, notes["faded"]) for row, ch in enumerate(x)]
    del x
    # Sources at full scale come out of any filtering with peaks a little
    # over it. FLAC holds integers, so such an item is stored that much
    # quieter and the game plays it back up by playback_db: the level is
    # the original's either way. (Each channel's peak, then theirs: no copy of the whole.)
    peak = float(np.max([np.max(np.abs(channel)) for channel in y])) if y.size else 0.0
    notes["playback_db"] = 0.0
    if peak > 0.999:
        y *= 0.999 / peak
        notes["playback_db"] = round(20 * math.log10(peak / 0.999), 3)
    worst = {
        "envelope": min(c["envelope"] for c in checks),
        "drift_db": max(c["drift_db"] for c in checks),
        "spectrum_db": max(c["spectrum_db"] for c in checks),
    }
    ok = (worst["envelope"] >= 0.98 or worst["drift_db"] <= 0.5) and worst["spectrum_db"] <= 1.5
    if notes["extended_db"] is not None and notes["extended_db"] > -6:
        ok = False
    return y, {"kind": kind, "loop": loop, "gain_db": round(20 * math.log10(gain), 2), **notes, "checks": worst, "fallback": not ok}


# --- music upmix -------------------------------------------------------------

# The STFT bins upmix_parts works out the masks for at once: a block's
# working arrays instead of a dozen spectra of the whole stream.
UPMIX_BINS = 64


def upmix(stereo, layout):
    """Stereo to 5.1 or 7.1 by primary/ambient extraction in the STFT domain
    (after Avendano and Jot 2004): per bin, the inter-channel coherence
    splits each channel into a direct part and an ambient part; the direct
    part's pan position sends its middle to the centre (6 dB down, to keep
    out of the dialogue's way) and the rest to the front pair; the ambient
    part, decorrelated by delays, goes to the surrounds. The LFE stays
    empty (the speakers' bass management takes the lows). Folded back down
    (L + 0.71 C + 0.71 S...), the fronts carry what they had."""
    return upmix_layout(upmix_parts(stereo), layout)


def upmix_parts(stereo):
    """The five signals both surround layouts are made of (front left and
    right, centre, left and right ambience), worked out once for both. Each
    bin's masks follow that bin alone (its coherence is smoothed along time),
    so they are worked out a block of bins at a time; each signal's spectrum
    is made and turned back by itself. The same arithmetic in the same order
    as one pass over whole spectra, in a fraction of the memory: a long
    battle's music took about 4 GB this way round twice over."""
    n = 2048
    frames = stereo.shape[1]
    if is_swbf2() and frames < n:
        stereo = np.pad(stereo, ((0, 0), (0, n - frames)))
    if stereo.shape[1] >= n:
        return upmix_blocks(stereo, frames)
    L, R = stereo
    hop = 512
    f, t, ZL = signal.stft(L, RATE, nperseg=n, noverlap=n - hop)
    _, _, ZR = signal.stft(R, RATE, nperseg=n, noverlap=n - hop)
    a = 0.8
    amb = np.empty(ZL.shape)
    centre_share = np.empty(ZL.shape)
    for first in range(0, ZL.shape[0], UPMIX_BINS):
        rows = slice(first, first + UPMIX_BINS)
        zl, zr = ZL[rows], ZR[rows]
        pLL = signal.lfilter([1 - a], [1, -a], np.abs(zl) ** 2, axis=1)
        pRR = signal.lfilter([1 - a], [1, -a], np.abs(zr) ** 2, axis=1)
        pLR = signal.lfilter([1 - a], [1, -a], zl * np.conj(zr), axis=1)
        coh = np.abs(pLR) / np.sqrt(pLL * pRR + 1e-20)
        block = np.clip(1 - coh, 0, 1) ** 0.5
        direct = 1 - block
        pan = (np.abs(zl) - np.abs(zr)) / (np.abs(zl) + np.abs(zr) + 1e-12)
        centre_share[rows] = direct * np.clip(1 - np.abs(pan), 0, 1) ** 2 * 0.5
        amb[rows] = block
    inv = lambda Z: signal.istft(Z, RATE, nperseg=n, noverlap=n - hop)[1][:frames]
    centre = lambda: (ZL + ZR) * 0.5 * centre_share
    fl = inv(ZL * (1 - amb) - centre() * 0.7071)
    fr = inv(ZR * (1 - amb) - centre() * 0.7071)
    c = inv(centre())
    al = inv(ZL * amb)
    ar = inv(ZR * amb)
    return fl, fr, c, al, ar


def upmix_blocks(stereo, frames):
    """upmix_parts a block of frames at a time (tools/zero_stft.py): each bin's coherence is smoothed
    along time by a one-pole filter whose state passes from block to block, so every number is the
    one the whole spectra give; the five signals are added up frame by frame as they come."""
    n = 2048
    hop = 512
    a = 0.8
    left = zero_stft.Plan(stereo[0], n, n - hop)
    right = zero_stft.Plan(stereo[1], n, n - hop)
    outputs = [zero_stft.Overlap(left.count, n, n - hop)]
    outputs += [zero_stft.Overlap(left.count, n, n - hop, norm=outputs[0].norm) for _ in range(4)]
    states = [np.zeros((left.bins, 1)), np.zeros((left.bins, 1)), np.zeros((left.bins, 1), dtype=complex)]
    for first in range(0, left.count, zero_stft.BLOCK):
        last = min(left.count, first + zero_stft.BLOCK)
        ZL, ZR = left.frames(first, last), right.frames(first, last)
        pLL, states[0] = signal.lfilter([1 - a], [1, -a], np.abs(ZL) ** 2, axis=1, zi=states[0])
        pRR, states[1] = signal.lfilter([1 - a], [1, -a], np.abs(ZR) ** 2, axis=1, zi=states[1])
        pLR, states[2] = signal.lfilter([1 - a], [1, -a], ZL * np.conj(ZR), axis=1, zi=states[2])
        coh = np.abs(pLR) / np.sqrt(pLL * pRR + 1e-20)
        del pLL, pRR, pLR
        amb = np.clip(1 - coh, 0, 1) ** 0.5
        direct = 1 - amb
        pan = (np.abs(ZL) - np.abs(ZR)) / (np.abs(ZL) + np.abs(ZR) + 1e-12)
        centre_share = direct * np.clip(1 - np.abs(pan), 0, 1) ** 2 * 0.5
        C = (ZL + ZR) * 0.5 * centre_share
        outputs[0].add(first, ZL * (1 - amb) - C * 0.7071)
        outputs[1].add(first, ZR * (1 - amb) - C * 0.7071)
        outputs[2].add(first, C)
        outputs[3].add(first, ZL * amb)
        outputs[4].add(first, ZR * amb)
    return tuple(out.result()[:frames] for out in outputs)


def upmix_chunks(parts, layout):
    """upmix_layout's rows a chunk of frames at a time, for write_opus_from: (channels, frames,
    chunk). Every number is the one the whole layout holds (a delayed row is the same samples
    shifted, with the same gain applied), without 6 or 8 whole rows in memory."""
    fl, fr, c, al, ar = parts
    frames = len(fl)

    def delayed(x, ms, start, end):
        shift = int(ms * RATE / 1000)
        out = np.zeros(end - start)
        first = max(start, shift)
        if first < end:
            out[first - start:] = x[first - shift:end - shift]
        return out

    if layout == "5.1":
        rows = lambda s, e: [fl[s:e], fr[s:e], c[s:e] * 0.5, np.zeros(e - s), delayed(al, 12, s, e) * 0.7071,
                             delayed(ar, 15, s, e) * 0.7071]
        return 6, frames, lambda s, e: np.array(rows(s, e))
    rows = lambda s, e: [fl[s:e], fr[s:e], c[s:e] * 0.5, np.zeros(e - s), delayed(al, 23, s, e) * 0.5,
                         delayed(ar, 27, s, e) * 0.5, delayed(al, 10, s, e) * 0.7071, delayed(ar, 13, s, e) * 0.7071]
    return 8, frames, lambda s, e: np.array(rows(s, e))


def upmix_layout(parts, layout):
    """5.1 or 7.1 from upmix_parts."""
    fl, fr, c, al, ar = parts
    delay = lambda x, ms: np.concatenate([np.zeros(int(ms * RATE / 1000)), x])[: len(x)]
    lfe = np.zeros_like(fl)
    if layout == "5.1":
        return np.array([fl, fr, c * 0.5, lfe, delay(al, 12) * 0.7071, delay(ar, 15) * 0.7071])
    # 7.1 (FL FR FC LFE BL BR SL SR): sides take the ambience, backs a later,
    # quieter copy.
    return np.array([fl, fr, c * 0.5, lfe, delay(al, 23) * 0.5, delay(ar, 27) * 0.5, delay(al, 10) * 0.7071, delay(ar, 13) * 0.7071])


# --- jobs --------------------------------------------------------------------

def write_flac(path, y):
    path.parent.mkdir(parents=True, exist_ok=True)
    part = path.with_name(f".{uuid.uuid4().hex}.part")
    try:
        sf.write(for_program(part), np.clip(np.asarray(y).T, -1, 1), RATE, subtype="PCM_24", format="FLAC")
        with part.open("rb+") as handle:
            os.fsync(handle.fileno())
        replace(part, path)
    finally:
        part.unlink(missing_ok=True)


# Opus bit rates for the streams, by channel count: transparent for this
# material (the sources are 4-bit ADPCM).
OPUS_RATES = {1: "96k", 2: "256k", 4: "320k", 6: "448k", 8: "576k"}
# The surround copies made of each stereo music segment: none. They were about three quarters of a
# music segment's processor time and two fifths of its memory (half the whole 2005 stage), and the
# client upmixes the stereo file for a 5.1 or 7.1 output as it plays, the same way (speaker levels
# within 0.05 dB). Records made before that name them still play them. BFE_ENHANCED_SURROUND=1
# makes them again.
SURROUND = ("5.1", "7.1") if os.environ.get("BFE_ENHANCED_SURROUND", "0").strip() == "1" else ()
LAYOUTS = ("5.1", "7.1")
# Frames handed to the encoder at a time (about 5 s).
OPUS_CHUNK = 1 << 18


def write_opus(path, y):
    """A stream file as Ogg Opus via ffmpeg. Above two channels it uses
    channel mapping 255 (discrete): the channels stay in the file's order and
    none is treated as an LFE, which Chromium decodes as written."""

    y = np.asarray(y)
    return write_opus_from(path, y.shape[0], y.shape[-1], lambda start, end: y[:, start:end])


def write_opus_from(path, channels, frames, chunk):
    """write_opus of `channels` rows of `frames` samples that chunk(start, end) hands over a few
    seconds at a time (the surround layouts are made that way instead of whole).

    The encode is read back whole before it takes the published name, so a damaged one never does.
    Returns the size and time it was read back at, which the rename keeps."""
    path.parent.mkdir(parents=True, exist_ok=True)
    cmd = [
        "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
        "-f", "f32le", "-ar", str(RATE), "-ac", str(channels), "-i", "pipe:0",
        "-c:a", "libopus", "-b:a", OPUS_RATES.get(channels, "512k"), "-vbr", "on", "-application", "audio",
        "-mapping_family", "255" if channels > 2 else "0",
    ]
    part = path.with_name(f".{uuid.uuid4().hex}.opus")
    ITEM["processes"] += 1
    try:
        # The interleaved 32-bit samples go in a few seconds at a time: the same bytes as one
        # whole copy of the stream, without holding two more copies of it.
        with subprocess.Popen([*cmd, for_program(part)], stdin=subprocess.PIPE) as encoder:
            try:
                for start in range(0, frames, OPUS_CHUNK):
                    piece = np.clip(np.asarray(chunk(start, min(frames, start + OPUS_CHUNK)), dtype=np.float32), -1, 1)
                    encoder.stdin.write(piece.T.tobytes())
                encoder.stdin.close()
            except BrokenPipeError:
                pass
            code = encoder.wait()
        if code:
            raise subprocess.CalledProcessError(code, cmd)
        with part.open("rb+") as output:
            os.fsync(output.fileno())
        # Taken before the bytes are read: a file changed after that no longer has this size and time.
        stamp = health.stamp(part)
        # As long as what was encoded: only a library's older files are taken with another length (repair_streams).
        if not complete_opus(part, frames):
            raise OSError(errno.EIO, "the encoded stream did not read back whole", str(path))
        replace(part, path)
        return stamp
    finally:
        part.unlink(missing_ok=True)


def sample_job(args, wait=True):
    """One sample made, or reused when made already; without wait, (sid, None) while another job
    makes it."""
    sid, pcm_bytes, rate, kind, loop, out, *proof = args
    root = Path(out)
    source = proof[0] if proof else None
    variant = len(proof) == 2
    stem = proof[1] if variant else sid
    path = root / "samples" / f"{stem}.flac"
    with segment_lock(root, "samples", stem, wait=wait) as held:
        if not held:
            return sid, None
        cached = cached_report(path.with_suffix(".json"), kind, loop, root, source)
        if cached is not None:
            return sid, cached
        x = np.frombuffer(pcm_bytes, dtype="<i2").astype(np.float64) / 32768
        band = source_band(x, rate) if MOD_SOUND else None
        if as_made(rate, band):
            path.parent.mkdir(parents=True, exist_ok=True)
            report = {"file": None, **as_made_report(kind, loop, rate, band)}
        else:
            y, report = enhance(x, rate, kind, loop, band=band)
            file = None if variant and report["fallback"] else f"samples/{stem}.flac"
            if file:
                write_flac(path, y)
            else:
                path.parent.mkdir(parents=True, exist_ok=True)
            report = {"file": file, "rate": RATE, "frames": int(y.shape[-1]), "source_rate": rate, **report}
        file = report["file"]
        if is_swbf2():
            record_span(report, x.size)
        proof = {"sourceSha256": source, "flacBytes": path.stat().st_size if file else 0} if source else {}
        if is_swbf2() and file:
            proof["flacSha256"] = hashlib.sha256(path.read_bytes()).hexdigest()
        write_record(path.with_suffix(".json"), kind, loop, report, **proof)
        return sid, report


def segment_files(report, root):
    """A segment's files by layout, as the report names them (relative to a
    sub-level's folder), under root."""
    return {layout: Path(root) / file for layout, file in report["files"].items()}


def report_files(report, root):
    """Every file an item's report names, under root: a sample's one `file`,
    or a segment's `files` by layout."""
    if report.get("files"):
        return list(segment_files(report, root).values())
    return [Path(root) / report["file"]] if report.get("file") else []


# What this process read of the shared records and samples, by path, as long as the file (its
# identity, time and size) stays the same: every 2005 battle looks over the records and samples it shares with the others
# (an era's voice in about 17 battles), and on Windows reading a file the preparation has just written
# costs milliseconds each.
READ = {}


def read_once(path, digest=False):
    """path's text (or with digest, its SHA-256), read again only once the file has changed."""
    stat = path.stat()
    key = (path, digest)
    seen = READ.get(key)
    if seen is not None and seen[0] == (stat.st_ino, stat.st_mtime_ns, stat.st_size):
        return seen[1]
    value = hashlib.sha256(path.read_bytes()).hexdigest() if digest else path.read_text(encoding="utf-8")
    if len(READ) > 50000:
        READ.clear()
    READ[key] = ((stat.st_ino, stat.st_mtime_ns, stat.st_size), value)
    return value


def current_entry(path, kind, loop):
    """The record at path when it was made by this version with these
    settings; else None."""
    try:
        entry = json.loads(read_once(path))
    except (OSError, ValueError):
        return None
    if entry.get("version") != VERSION or entry.get("kind") != kind or entry.get("loop") != loop:
        return None
    return entry


def cached_report(path, kind, loop, root=None, source=None):
    """The report of an item made before with the same settings, when every
    file of it is still there; else None."""
    entry = current_entry(path, kind, loop)
    if entry is None:
        return None
    report = entry.get("report") or {}
    if is_swbf2():
        if "source_frames" not in report:
            return None
        if report.get("reason") == "empty" and report.get("source_frames") == 0:
            return report
    if source and report.get("fallback") is True and report.get("file") is None:
        return report if entry.get("sourceSha256") == source else None
    # A mod's stream segment that plays as the mod made it has no file (MOD_SOUND).
    if report.get("reason") == "as-made" and report.get("fallback") is True and not report.get("files"):
        return report
    files = report_files(report, OUT if root is None else root)
    if not files or not all(file.exists() for file in files):
        return None
    if source and (entry.get("sourceSha256") != source or entry.get("flacBytes") != files[0].stat().st_size):
        return None
    if is_swbf2() and report.get("file") and entry.get("flacSha256") != read_once(files[0], digest=True):
        return None
    return report


def cached_segment(stream, key, kind, loop):
    return cached_report(OUT / "streams" / stream / f"{key}.json", kind, loop)


def cached_sample(sid, kind, loop):
    return cached_report(OUT / "samples" / f"{sid}.json", kind, loop)


def write_record(path, kind, loop, report, **proof):
    """An item's record in the shared folder, written whole: another
    sub-level's run finds it complete or not at all."""
    # Battles may share a sample and finish its enhancement concurrently.
    # A unique sibling keeps one writer from renaming another's staging file.
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent,
                                     prefix=path.name + ".", suffix=".part",
                                     newline="\n", delete=False) as handle:
        part = Path(handle.name)
        try:
            json.dump({"version": VERSION, "kind": kind, "loop": loop, "report": report, **proof}, handle)
        except BaseException:
            part.unlink(missing_ok=True)
            raise
    try:
        replace_shared(part, path, kind, loop)
    finally:
        part.unlink(missing_ok=True)


def replace_shared(part, path, kind, loop):
    """part over path. On Windows the rename is refused while another battle
    has path open (reading it, or replacing it with the same record): retry
    briefly (zero_retry), then count it done when a current record is already
    there (every writer writes the item's files before its record)."""
    try:
        replace(part, path)
    except PermissionError:
        if current_entry(path, kind, loop) is None:
            raise


def write_json(path, data):
    part = path.with_name(f".{uuid.uuid4().hex}.part")
    try:
        write_text_lf(part, json.dumps(data, indent=1, sort_keys=True))
        replace(part, path)
    finally:
        part.unlink(missing_ok=True)


@contextmanager
def segment_lock(out, stream, key, *, path=None, wait=True):
    """Reserve one byte per segment in the existing preparation lock file. Without wait, a segment
    another job holds is not waited for: the context gives False (else True)."""
    if path is None:
        path = out.parent.parent / ".locks" / "audio-index.lock"
    path.parent.mkdir(parents=True, exist_ok=True)
    offset = 1 + (zlib.crc32((stream + "/" + key).encode()) & 0x7fffffff)
    started = time.monotonic()
    with path.open("a+b") as handle:
        if os.name == "nt":
            import msvcrt
            handle.seek(offset)
            while True:
                try:
                    msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
                    break
                except OSError as error:
                    # A byte another handle holds: EACCES (Wine's runtime says 0); anything else is an error.
                    if error.errno not in (errno.EACCES, errno.EDEADLOCK, 0):
                        raise
                    if not wait:
                        yield False
                        return
                    time.sleep(0.05)
            ITEM["lock"] += time.monotonic() - started
            try:
                yield True
            finally:
                # Released at once rather than whenever Windows gets to it after the handle closes.
                try:
                    handle.seek(offset)
                    msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
                except OSError:
                    pass
            return
        import fcntl
        try:
            fcntl.lockf(handle, fcntl.LOCK_EX if wait else fcntl.LOCK_EX | fcntl.LOCK_NB, 1, offset)
        except (BlockingIOError, PermissionError):
            yield False
            return
        ITEM["lock"] += time.monotonic() - started
        yield True  # Closing the descriptor also releases the lock after an interrupted job.


def shared_stream_settings(session, stream, settings):
    """The first reference chooses the treatment for a shared stream during this preparation."""
    if session is None:
        return settings
    choices = session / "streams.json"
    with segment_lock(OUT, "", ""):
        saved = json.loads(choices.read_bytes()) if choices.exists() else {}
        if stream in saved:
            return tuple(saved[stream])
        saved[stream] = settings
        pending = choices.with_suffix(".tmp")
        write_text_lf(pending, json.dumps(saved))
        replace(pending, choices)
        return settings


def made_stream_settings(stream):
    """The treatment a shared stream was made with, None when it is not made. A battle made by itself (one whose
    manifest was lost) keeps it: its own would make the stream again under the other battles, whose manifests
    have the gain of the one there is."""
    for path in sorted((OUT / "streams" / stream).glob("*.json")):
        try:
            entry = json.loads(path.read_bytes())
            settings = entry["kind"], entry["loop"]
        except (OSError, ValueError, KeyError, TypeError):
            continue
        if current_entry(path, *settings) is not None:
            return settings
    return None


def plan_stream_settings(session, battles):
    """Each shared stream's treatment for this preparation, decided before any battle's sound starts:
    the first battle in `battles` (the plan's order) that opens it, as shared_stream_settings does for
    the first to ask. Battles can then start in any order and in any number at once and still make
    the same files (two 2005 battles treat their era's music differently: one plays it once)."""
    if session is None:
        return
    planned = {}
    for battle in battles:
        path = PUBLIC / battle / "sound.json"
        if not path.is_file():
            continue
        manifest = json.loads(path.read_text(encoding="utf-8"))
        kinds = stream_kinds(manifest)
        for name in manifest.get("streams", []):
            planned.setdefault(name, list(kinds.get(name, ("voice" if "vo" in name else "ambience", False))))
    choices = session / "streams.json"
    with segment_lock(OUT, "", ""):
        saved = json.loads(choices.read_bytes()) if choices.exists() else {}
        for name, settings in planned.items():
            saved.setdefault(name, settings)
        pending = choices.with_suffix(".tmp")
        write_text_lf(pending, json.dumps(saved))
        replace(pending, choices)


def segment_job(args, wait=True):
    """One stream segment made, or reused when made already. Without wait, a segment another job is
    making comes back with no report (stream, key, None), to be tried again later."""
    stream, key = args[:2]
    kind, loop, out = args[-3:]
    root = Path(out)
    with segment_lock(root, stream, key, wait=wait) as held:
        if not held:
            return stream, key, None
        report = cached_report(root / "streams" / stream / f"{key}.json", kind, loop, root)
        if report is not None:
            return stream, key, report
        return encode_segment(args)


# The workers live on through every battle of the stage: after each item a worker gives the heap it
# freed back to the system (zero_memory.trim, about a millisecond), so thousands of short items and
# the long ones between them leave nothing behind that the items' plan no longer counts.


def made(make, job):
    """make(args, wait) for the pool, from job (args, wait): (its result, (seconds it took, seconds
    it waited for another job's lock, encoder processes it started, streams it published, each with
    the size and time it was verified at))."""
    ITEM.update(lock=0., processes=0, verified={})
    started = time.monotonic()
    try:
        result = make(job[0], wait=job[1])
    finally:
        zero_memory.trim()
    return result, (time.monotonic() - started, ITEM["lock"], ITEM["processes"], ITEM["verified"])


def segment_try(job):
    """segment_job for the pool: (args, wait); see made()."""
    return made(segment_job, job)


def sample_try(job):
    """sample_job for the pool: (args, wait); see made()."""
    return made(sample_job, job)


def record_span(report, source_frames):
    report["source_frames"] = source_frames
    if report["loop"]:
        report["source_loop"] = [0, source_frames]
        report["loop_frames"] = [0, report["frames"]]


def encode_segment(args, layouts=None):
    stream, key, raw, channels, substreams, interleave, size, rate, *span, kind, loop, out = args
    base = Path(out) / "streams" / stream
    if span == [0]:
        base.mkdir(parents=True, exist_ok=True)
        report = {"files": {}, "rate": RATE, "frames": 0, "channels": channels * substreams,
                  "source_rate": rate, "source_frames": 0, "kind": kind, "loop": loop,
                  "fallback": True, "reason": "empty"}
        write_record(base / f"{key}.json", kind, loop, report)
        return stream, key, report
    if substreams > 1:
        parts = [bytearray() for _ in range(substreams)]
        for k, pos in enumerate(range(0, len(raw), interleave)):
            parts[k % substreams] += raw[pos:pos + interleave]
        decoded = []
        for part in parts:
            # Interleaved 2005 banks count playable frames across the padded planes.
            length = len(part) if span else size // substreams
            decoded.extend(decode_xbox_adpcm(bytes(part[:length]), channels))
    else:
        decoded = decode_xbox_adpcm(raw[:size], channels)
    frames = min(len(c) for c in decoded)
    if span:
        if frames < span[0]:
            raise ValueError(f"{stream}/{key}: decoded {frames} source frames, expected {span[0]}")
        frames = span[0]
    source = Int16Channels([np.frombuffer(c, dtype=np.int16)[:frames] for c in decoded])
    band = source_band(source, rate) if MOD_SOUND else None
    if as_made(rate, band):
        base.mkdir(parents=True, exist_ok=True)
        report = {"files": {}, "channels": channels * substreams, **as_made_report(kind, loop, rate, band)}
        if span:
            record_span(report, frames)
        write_record(base / f"{key}.json", kind, loop, report)
        return stream, key, report
    y, report = enhance(source, rate, kind, loop, band=band)
    del decoded, source
    native = "stereo" if y.shape[0] == 2 else f"{y.shape[0]}ch"
    files = {native: f"streams/{stream}/{key}.opus"}
    # The encoders run beside the work: the stereo file while the surround is worked out, the two
    # surround layouts side by side (each its own ffmpeg, fed the same bytes as one after another).
    from concurrent.futures import ThreadPoolExecutor
    with ThreadPoolExecutor(3) as encoders:
        encodes = {}
        if layouts is None or native in layouts:
            encodes[native] = encoders.submit(write_opus, base / f"{key}.opus", y)
        if kind == "music" and y.shape[0] == 2:
            # A repair (layouts given) makes what the record already names.
            made = SURROUND if layouts is None else LAYOUTS
            wanted = [layout for layout in made if layouts is None or layout in layouts]
            parts = upmix_parts(y) if wanted else None
            for layout in made:
                if layout in wanted:
                    encodes[layout] = encoders.submit(write_opus_from, base / f"{key}.{layout}.opus",
                                                      *upmix_chunks(parts, layout))
                files[layout] = f"streams/{stream}/{key}.{layout}.opus"
            # Copies an earlier preparation made of this segment are not left behind unnamed.
            for layout in LAYOUTS:
                if layout not in made:
                    (base / f"{key}.{layout}.opus").unlink(missing_ok=True)
        for layout, encode in encodes.items():
            ITEM["verified"][files[layout]] = encode.result()
    report = {"files": files, "rate": RATE, "frames": int(y.shape[-1]), "channels": int(y.shape[0]), "source_rate": rate, **report}
    if span:
        record_span(report, frames)
    write_record(base / f"{key}.json", kind, loop, report)
    return stream, key, report


def segment_args(stream, key, index, data, kind, loop, out):
    offset, size, frames, rate = index["segments"][key]
    count = index.get("substreams", 1)
    interleave = index.get("substreamInterleave", 0)
    block = interleave * count
    length = math.ceil(size / block) * block if count > 1 and block else size
    span = ()
    if is_swbf2():
        if (index.get("format") != 5 or count < 1 or rate <= 0 or frames < 0 or frames % count
                or bool(frames) != bool(size) or (count > 1 and interleave <= 0)
                or offset < 0 or offset + length > len(data)):
            raise ValueError(f"Invalid 2005 ADPCM segment {stream}/{key}")
        span = (frames // count,)
    return stream, key, data[offset:offset + length], index["channels"], count, interleave, size, rate, *span, kind, loop, str(out)


_BIT_REVERSE = bytes(int(f"{n:08b}"[::-1], 2) for n in range(256))


def complete_opus(path, frames, *, accept_decodable=False):
    """Check every Ogg page, one logical stream, and the Opus play length."""
    try:
        data = path.read_bytes()
    except FileNotFoundError:
        return False
    pos = seq = 0
    serial = skip = None
    while pos + 27 <= len(data):
        tag, version, flags, granule, stream, number, crc, count = struct.unpack_from("<4sBBqIIIB", data, pos)
        packets = pos + 27 + count
        end = packets + sum(data[pos + 27:packets])
        if tag != b"OggS" or version or number != seq or end > len(data):
            return False
        page = data[pos:pos+22] + bytes(4) + data[pos+26:end]
        reflected = zlib.crc32(page.translate(_BIT_REVERSE), 0xffffffff) ^ 0xffffffff
        if int.from_bytes(reflected.to_bytes(4, "little").translate(_BIT_REVERSE), "big") != crc:
            return False
        if seq == 0:
            if not flags & 2 or data[packets:packets+8] != b"OpusHead" or packets + 12 > end:
                return False
            serial = stream
            skip = int.from_bytes(data[packets+10:packets+12], "little")
        elif stream != serial or flags & 2:
            return False
        if flags & 4:
            if end != len(data) or seq == 0 or granule <= skip:
                return False
            if granule - skip == frames:
                return True
            # Older manifests can disagree with the end granule of a complete encode.
            return accept_decodable and subprocess.run(
                ["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-i", for_program(path), "-f", "null", "-"],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120).returncode == 0
        pos = end
        seq += 1
    return False


def place_stream(source, target):
    target.parent.mkdir(parents=True, exist_ok=True)
    if target.exists() and source.samefile(target):
        return
    part = target.with_name(f".{uuid.uuid4().hex}.part")
    try:
        try:
            os.link(source, part)
        except OSError:
            shutil.copyfile(source, part)
            with part.open("rb+") as output:
                os.fsync(output.fileno())
        replace(part, target)
    finally:
        part.unlink(missing_ok=True)


def prepared_streams():
    """Yield battle references and any shared encodes published before their battle manifest."""
    referenced = set()
    for manifest in sorted(OUT.glob("*/manifest.json")):
        try:
            for stream, segments in json.loads(manifest.read_bytes())["streams"].items():
                for key, report in segments.items():
                    yield manifest.parent, stream, key, report
                    if isinstance(report, dict) and isinstance(report.get("files"), dict):
                        referenced.add((stream, key))
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
            print(f"Could not read Enhanced Sound manifest {manifest}: {error}", flush=True)
    for record in sorted((OUT / "streams").glob("*/*.json")):
        stream, key = record.parent.name, record.stem
        if (stream, key) not in referenced:
            try:
                entry = json.loads(record.read_bytes())
                if entry["version"] == VERSION:
                    yield None, stream, key, entry["report"]
            except (OSError, ValueError, KeyError, TypeError) as error:
                print(f"Could not read Enhanced Sound receipt {record}: {error}", flush=True)


def restore_battle_manifests():
    """Rebuild interrupted optional manifests from the battle's prepared bank."""
    ok = True
    paths = set(OUT.glob("*/manifest.json"))
    receipt = OUT.parent.parent / (".prepare-swbf2.json" if is_swbf2() else ".prepare.json")
    try:
        for step in json.loads(receipt.read_bytes())["done"]:
            if isinstance(step, str) and step.startswith("audio:"):
                bank = step[6:]
                if bank and bank not in (".", "..") and not any(c in bank for c in "/\\:"):
                    paths.add(OUT / bank / "manifest.json")
    except (OSError, ValueError, TypeError, KeyError):
        pass
    for path in sorted(paths):
        try:
            battle = json.loads(path.read_bytes())
            if isinstance(battle.get("streams"), dict) and isinstance(battle.get("samples"), dict):
                continue
        except (OSError, ValueError, AttributeError):
            pass
        name = path.parent.name
        if not (PUBLIC / name / "sound.json").is_file():
            print(f"Enhanced Sound for {name} is missing its source manifest", flush=True)
            ok = False
            continue
        result = subprocess.run([sys.executable, __file__, name, "--jobs", "2"], stdin=subprocess.DEVNULL)
        ok = result.returncode == 0 and ok
    return ok


def battle_sample(sid, report, battle, variant, stamps=None):
    """The released sound reader follows the battle-relative file and its parity verdict. `stamps` is the
    Enhanced sound's listing (health.listing): a battle's file with the size and time of the shared one is its
    link, or its copy made in the same moment, and is not asked about again."""
    if not report.get("file"):
        return report
    master = OUT / report["file"]
    name = f"samples/{sid}.flac" if variant else report["file"]
    alias = battle / name
    if stamps is not None:
        shared = stamps.get(report["file"])
        if shared is not None and shared[0] is not None and stamps.get(f"{battle.name}/{name}") == shared:
            return {**report, "file": name} if variant else report
    if not alias.exists() or (not master.samefile(alias) and not filecmp.cmp(master, alias, shallow=False)):
        place_stream(master, alias)
    return {**report, "file": name} if variant else report


def repair_samples(choices=None, changed=None):
    """Every battle's samples as its manifest names them, each made again when it is not as its record says.
    The banks the samples are read from stay open between samples, and the files' sizes and times come from one
    reading of the folders (chosen_sample, battle_sample)."""
    opened = {}
    try:
        return repair_samples_with(choices, changed, opened)
    finally:
        for handle in opened.values():
            handle.close()


def repair_samples_with(choices, changed, opened):
    manifests = sorted(OUT.glob("*/manifest.json"))
    if not manifests:
        return True
    if choices is None:
        choices = shared_sample_choices()
    stamps = health.listing(OUT)
    verified = {}
    ok = True
    for path in manifests:
        try:
            manifest = json.loads(path.read_bytes())
            samples = manifest.get("samples", {})
            manifest_changed = False
            banks = choices
            if is_swbf2() and samples:
                bank = path.parent.name
                source = json.loads((PUBLIC / bank / "sound.json").read_bytes())
                kinds, loops = sample_kinds(source)
                banks = {sid: choices.get(sid, [bank, *span, kinds.get(sid, "effects"), sid in loops])
                         for sid, span in source["samples"].items()}
            for sid in banks.keys() & samples.keys():
                bank = path.parent.name
                variant = not is_swbf2()
                request = banks[sid][bank] if variant else banks[sid]
                filename = f"samples/{sid}.flac"
                if changed is not None and not any(
                    name == f"enhanced/{bank}/{filename}" or name in (f"enhanced/{filename}", f"enhanced/samples/{sid}.json")
                    or name.startswith(f"enhanced/samples/{sid}-") for name in changed
                ):
                    continue
                job = chosen_sample(sid, request, variant=variant, opened=opened)
                cache_key = job[-1] if variant else sid
                if cache_key not in verified:
                    _, verified[cache_key] = sample_job(job)
                    # The job may just have made the shared file again: its size and time as they are now.
                    made = verified[cache_key].get("file")
                    if made:
                        stamps[made] = health.stamp(OUT / made)
                report = battle_sample(sid, verified[cache_key], path.parent, variant, stamps)
                if samples[sid] != report:
                    samples[sid] = report
                    manifest_changed = True
            if manifest_changed:
                write_json(path, manifest)
            if not is_swbf2():
                for sid in choices.keys() & samples.keys():
                    if samples[sid].get("file") is None:
                        (path.parent / "samples" / f"{sid}.flac").unlink(missing_ok=True)
        except (OSError, ValueError, KeyError, TypeError, AttributeError, IndexError, subprocess.SubprocessError) as error:
            ok = False
            print(f"Could not update Enhanced Sound samples for {path.parent.name}: {error}", flush=True)
    if ok and not is_swbf2():
        # Battle aliases have been published by name. Retire the old single-treatment masters.
        for sid in choices:
            for suffix in (".flac", ".json"):
                (OUT / "samples" / (sid + suffix)).unlink(missing_ok=True)
    return ok



def repair_streams(progress=None, *, record=None):
    """Verify changed files. A failed repair is retried only after its inputs change.

    Every battle plays the shared stream, so that is the file verified. A battle's own copy or link of one, from
    a library made when each battle had them, is played before the shared one: it is verified too, and put back
    from the shared one when it is damaged. A battle without one is not given one.

    Every file's size and time come from one reading of the folders (health.listing), and a file that is as it
    was when it was verified is not asked about again: neither one the record has, nor one this preparation read
    back before publishing it (health.remember_encodes). A 2005 library with its battles' links holds a hundred
    thousand stream files: a call a file for each of the three looks this takes at one, and a path worked out for
    each, were most of the five minutes a player's update spent here on a check that found nothing to repair.
    Files are named as the record names them: from the Enhanced sound's folder, "/" between the parts."""
    root = OUT.parent.parent
    if record is None:
        record = health.load(root)
    previous = record.get("streams", {})
    fresh, remembered = health.remembered_encodes(root)
    stamps = health.listing(OUT)
    files_checked = {}
    inodes = {}
    sources = {}
    encoded = linked = 0
    errors = (OSError, ValueError, KeyError, TypeError, AttributeError, IndexError, subprocess.SubprocessError)
    absent = [None, None]

    def restamp(key):
        """A file this run changed, or another process may have: its size and time are read again."""
        stamps[key] = health.stamp(OUT / key)

    def status(key, frames, source):
        stamp = stamps.get(key, absent)
        if key in files_checked and files_checked[key][:2] == stamp:
            return files_checked[key][2]
        old = previous.get(key)
        if isinstance(old, list) and old[:2] == stamp:
            denied = old[2:5] == ["failed", source, "permission"] and old[6:] == [os.access((OUT / key).parent, os.W_OK)]
            if old[2:] == ["ok"] or old[2:5] == ["failed", source, "source"] or denied:
                files_checked[key] = old
                return old[2]
        verdict = "damaged"
        if stamp[0] is not None and stamp in fresh.get(key, ()):
            verdict = "ok"
        elif stamp[0] is not None:
            path = OUT / key
            info = path.stat()
            inode = (info.st_dev, info.st_ino or key, *stamp)
            if inode not in inodes:
                inodes[inode] = complete_opus(path, frames, accept_decodable=True)
            if inodes[inode]:
                verdict = "ok"
        files_checked[key] = [*stamp, verdict]
        return verdict

    def failed(key, source, error):
        if health.permission_failure(error):
            reason = ["permission", str(error), os.access((OUT / key).parent, os.W_OK)]
        elif health.retryable_io(error) or isinstance(error, subprocess.SubprocessError):
            reason = ["retry", str(error)]
        else:
            reason = ["source", str(error)]
        restamp(key)
        files_checked[key] = [*stamps[key], "failed", source, *reason]
        print(f"Enhanced Sound kept {key}: {error}", flush=True)

    previous_battle = None
    for battle, stream, key, report in prepared_streams():
        if progress and battle is not None and battle != previous_battle:
            progress(battle.name)
            previous_battle = battle
        try:
            files = report["files"]
            if any(not name or name in (".", "..") or any(c in name for c in "/\\:") for name in (stream, key)):
                raise ValueError("Invalid stream name")
            for layout, file in files.items():
                suffix = "." + layout if layout in ("5.1", "7.1") else ""
                if file != f"streams/{stream}/{key}{suffix}.opus":
                    raise ValueError("Invalid stream layout path")
            if not files:
                continue
            frames = report["frames"]
            if stream not in sources:
                # A stream's index and data are every segment's of it: asked about once.
                index = PUBLIC / "streams" / (stream + ".json")
                bank = index.with_suffix(".bin")
                sources[stream] = (index, bank, [health.stamp(index), health.stamp(bank)])
            index, bank, source = sources[stream]
            bad = {layout for layout, file in files.items() if status(file, frames, source) == "damaged"}
            if bad:
                with segment_lock(OUT, stream, key):
                    # Another process may have made it while this one waited for the lock.
                    for layout in bad:
                        restamp(files[layout])
                    bad = {layout for layout in bad if status(files[layout], frames, source) == "damaged"}
                    if bad:
                        try:
                            args = segment_args(stream, key, json.loads(index.read_bytes()), bank.read_bytes(),
                                                report["kind"], report["loop"], OUT)
                            encode_segment(args, bad)
                            for layout in bad:
                                fresh.setdefault(files[layout], []).append(ITEM["verified"].pop(files[layout], None))
                                restamp(files[layout])
                                if status(files[layout], frames, source) != "ok":
                                    failed(files[layout], source, "incomplete encode")
                                else:
                                    encoded += 1
                        except errors as error:
                            for layout in bad:
                                failed(files[layout], source, error)
            if battle is not None:
                for file in files.values():
                    alias = f"{battle.name}/{file}"
                    if alias not in stamps:
                        continue  # The battle plays the shared stream.
                    master_state = status(file, frames, source)
                    alias_source = [*source, stamps.get(file, absent)]
                    if status(alias, frames, alias_source) == "damaged":
                        if master_state != "ok":
                            failed(alias, alias_source, "shared stream unavailable")
                            continue
                        try:
                            place_stream(OUT / file, OUT / alias)
                            restamp(alias)
                            files_checked[alias] = [*stamps[alias], "ok"]
                            linked += 1
                        except errors as error:
                            failed(alias, alias_source, error)
        except errors as error:
            print(f"Could not verify Enhanced Sound stream {stream}/{key}: {error}", flush=True)
    record["streams"] = files_checked
    record["failedStreams"] = sum(row[2] == "failed" for row in files_checked.values())
    if any(row[2] == "failed" and row[4] == "retry" for row in files_checked.values()):
        record["retryEnhanced"] = health.retry_later(OUT, "stream encoder or filesystem error")
    else:
        record.pop("retryEnhanced", None)
    health.save(root, record, remembered)
    return encoded, linked


def stream_kinds(manifest):
    """Each stream's kind and whether it loops, from the properties that
    play it."""
    names = manifest.get("names", {})
    kinds = {}
    for o in manifest["objects"]:
        if o["type"] not in ("SoundStreamProperties", "SoundStream") or not o.get("Stream"):
            continue
        stream = names.get(o["Stream"], o["Stream"])
        bus = o.get("Bus")
        kind = "music" if o["type"] == "SoundStream" or bus in ("0x4d9942af", "0x9f9c4fd4") else None
        if not kind:
            kind = "voice" if "vo" in stream else "ambience"
        kinds.setdefault(stream, (kind, (o.get("Looping") or 0) > 0 or kind == "ambience"))
    return kinds


class Progress:
    """How much of this run's sound is made, by length (seconds): printed as
    an @@ progress line for prepare.py at most every two seconds when it asks
    (BFE_STEP_PROGRESS). Sound found made before leaves the whole. A step
    that runs this tool once for each of several battles says which one this
    is (BFE_STEP_PART, "2/44"), and the line then tells of the whole step."""

    def __init__(self, whole, battle=None):
        self.whole, self.made, self.said = whole, 0., 0.
        self.on = bool(os.environ.get("BFE_STEP_PROGRESS"))
        # Named in each line when one process makes several battles (serve).
        self.battle = battle
        self.part, self.parts = 0, 1
        at, _, of = os.environ.get("BFE_STEP_PART", "").partition("/")
        if at.isdigit() and of.isdigit() and int(at) < int(of):
            self.part, self.parts = int(at), int(of)

    def add(self, seconds, before=False):
        if before:
            self.whole -= seconds
        else:
            self.made += seconds
        now = time.time()
        if self.on and self.whole > 0 and now - self.said >= 2:
            self.said = now
            done = (self.part + min(self.made / self.whole, 1.)) / self.parts
            line = {"event": "progress", "progress": round(done, 3)}
            if self.battle is not None:
                line["battle"] = self.battle
            print("@@" + json.dumps(line), flush=True)


def segment_seconds(index, key):
    """A stream segment's length in seconds, its frames over its rate."""
    _, _, frames, rate = index["segments"][key]
    return frames / rate if rate > 0 else 0.


def streams_seconds(names):
    """The length of the named streams' segments, those that can be read."""
    whole = 0.
    for name in names:
        try:
            index = json.loads((PUBLIC / "streams" / f"{name}.json").read_text(encoding="utf-8"))
            whole += sum(segment_seconds(index, key) for key in index["segments"])
        except (OSError, ValueError, TypeError, KeyError):
            continue
    return whole


class BankSlice:
    """A 2004 sample's bytes in its battle's bank, copied out only when the sample starts: its len()
    is what the slice holds (cut at the bank's end, as slicing the bank cut it)."""
    __slots__ = ("start", "end")

    def __init__(self, offset, size, whole):
        self.start, self.end = min(offset, whole), min(offset + size, whole)

    def __len__(self):
        return max(0, self.end - self.start)

    def take(self, bank):
        return bytes(bank[self.start:self.end])


class Battle:
    """One battle's Enhanced sound as a group of items for zero_memory.run_groups: the samples and
    stream segments it still needs (items: the stream segments, the long ones first, then the
    samples), what happens as each ends (done) and what it writes once all have (finish). main()
    makes one battle; serve() makes several through one pool, so one battle's last long items run
    beside the next one's first. Which items run beside which changes nothing in what each makes,
    and a battle's records keep the order they have when it is made alone. data: the streams'
    files (StreamFiles), a segment's bytes read from them as it starts."""

    def __init__(self, sublevel, data, session=None, only=None, count=0, named=False):
        self.sublevel, self.only, self.data = sublevel, only, data
        self.tag = f"[{sublevel}] " if named else ""
        manifest = json.loads((PUBLIC / sublevel / "sound.json").read_text(encoding="utf-8"))
        # The bank mapped, not read: a sample's bytes are copied out as it starts (BankSlice), so the
        # battles in hand hold no copies of their samples.
        self.bank = read_archive(PUBLIC / sublevel / "bank.bin") if only != "streams" else b""
        self.out = OUT / sublevel
        self.out.mkdir(parents=True, exist_ok=True)
        self.result_path = self.out / "manifest.json"
        try:
            result = json.loads(self.result_path.read_bytes())
            if not isinstance(result.get("streams"), dict) or not isinstance(result.get("samples"), dict):
                raise ValueError("Invalid Enhanced Sound manifest")
        except (OSError, ValueError, TypeError, AttributeError):
            result = {}
        result.update({"version": VERSION, "tool": "tools/enhance_audio.py", "rate": RATE, "method": "dsp"})
        result.setdefault("samples", {})
        result.setdefault("streams", {})
        self.result = result
        self.started = time.time()
        self.progress = Progress(0. if only == "samples" else streams_seconds(manifest.get("streams", [])),
                                 battle=sublevel if named else None)
        self.rows = {"sample": {}, "segment": {}}
        self.made = {"sample": 0, "segment": 0}
        self.reused = {"sample": 0, "segment": 0}
        # Samples and segments another battle's job was making: not waited for the first time, so
        # they come again at the end of the queue.
        self.busy_samples, self.busy_segments = set(), set()
        # For its line in the log (finish): items run, their own seconds, seconds waiting for another
        # battle's job, items handed back for it, encoder processes; run_groups adds its memory waits.
        self.spent_on = {"runs": 0, "seconds": 0., "lock": 0., "again": 0, "processes": 0}
        # The streams its items published, with the size and time each was verified at (finish).
        self.verified = {}
        # The service's plan, named in that line (serve sets it).
        self.plan = ""
        self.length, self.segment_length, self.indexes, self.choices = {}, {}, {}, {}
        samples = self._samples(manifest, session, count) if only != "streams" else []
        segments = self._segments(manifest, session, count) if only != "samples" else []
        self.items = [("segment", index, job) for index, job in enumerate(segments)] + \
                     [("sample", index, job) for index, job in enumerate(samples)]

    def _samples(self, manifest, session, count):
        kinds, loops = sample_kinds(manifest)
        self.choices = choices = session_sample_choices(session)
        jobs = []
        for sid, (offset, frames, rate) in manifest["samples"].items():
            kind, loop = kinds.get(sid, "effects"), sid in loops
            variant = sid in choices and not is_swbf2()
            if variant:
                job = chosen_sample(sid, choices[sid][self.sublevel], variant=True)
                report = cached_report(OUT / "samples" / f"{job[-1]}.json", kind, loop, OUT, job[6])
            elif is_swbf2():
                job = chosen_sample(sid, choices.get(sid, [self.sublevel, offset, frames, rate, kind, loop]))
                report = cached_report(OUT / "samples" / f"{sid}.json", job[3], job[4], OUT, job[6])
            else:
                job = (sid, BankSlice(offset, 2 * frames, len(self.bank)), rate, kind, loop, str(OUT))
                report = cached_sample(sid, kind, loop)
            if report:
                self.result["samples"][sid] = battle_sample(sid, report, self.out, variant)
                self.reused["sample"] += 1
                continue
            jobs.append(job)
        if count:
            jobs = jobs[:count]
        self.length = {job[0]: len(job[1]) / 2 / job[2] if job[2] > 0 else 0. for job in jobs}
        self.progress.whole += sum(self.length.values())
        self.made["sample"] = len(jobs)
        return jobs

    def _segments(self, manifest, session, count):
        kinds = stream_kinds(manifest)
        jobs = []
        for name in manifest.get("streams", []):
            index = json.loads((PUBLIC / "streams" / f"{name}.json").read_text(encoding="utf-8"))
            self.indexes[name] = index
            settings = kinds.get(name, ("voice" if "vo" in name else "ambience", False))
            if session is None:
                settings = made_stream_settings(name) or settings
            kind, loop = shared_stream_settings(session, name, settings)
            items = list(index["segments"].items())
            if count:
                items = items[:count]
            for key, _ in items:
                report = cached_segment(name, key, kind, loop)
                if report:
                    self.result["streams"].setdefault(name, {})[key] = report
                    self.reused["segment"] += 1
                    self.progress.add(segment_seconds(index, key), before=True)
                    continue
                jobs.append((name, key, kind, loop))
                self.segment_length[name, key] = segment_seconds(index, key)
        # The long segments (music) first, so no one of them ends the run alone.
        jobs.sort(key=lambda job: -self.indexes[job[0]]["segments"][job[1]][1])
        self.made["segment"] = len(jobs)
        return jobs

    def cost(self, item):
        """The memory an item is planned to need while it is made."""
        kind, _, job = item
        if kind == "sample":
            return item_bytes(self.length[job[0]], 1)
        return segment_bytes(self.indexes[job[0]], job[1], job[2])

    def key(self, item):
        """A stream segment is the same item for every battle that asks for it with the same
        treatment (its record is one file the battles share): a battle takes the result of the one
        already making it. Samples are short and each battle makes its own (a sample another job is
        making comes again later)."""
        kind, _, job = item
        return ("segment", *job) if kind == "segment" else None

    def task(self, item):
        """(function, argument) that make an item in a worker."""
        kind, _, job = item
        if kind == "sample":
            if isinstance(job[1], BankSlice):
                job = (job[0], job[1].take(self.bank), *job[2:])
            return sample_try, (job, job[0] in self.busy_samples)
        name, key, stream_kind, loop = job
        # A segment's bytes are read from its stream when it starts, not all held here at once.
        return segment_try, (segment_args(name, key, self.indexes[name], self.data[name], stream_kind, loop, OUT),
                             (name, key) in self.busy_segments)

    def spent(self, item, outcome):
        """What running an item cost (made()): counted for this battle's line in the log."""
        seconds, lock, processes, verified = outcome[1]
        self.spent_on["runs"] += 1
        self.spent_on["seconds"] += seconds
        self.spent_on["lock"] += lock
        self.spent_on["processes"] += processes
        self.verified.update(verified)

    def done(self, item, outcome):
        """An item ended with outcome (made(): its result and what it cost): True when another job
        was making it, so it comes again."""
        kind, index, _ = item
        outcome = outcome[0]
        if kind == "sample":
            sid, report = outcome
            if report is None:
                self.busy_samples.add(sid)
                self.spent_on["again"] += 1
                return True
            self.rows["sample"][index] = (sid, battle_sample(sid, report, self.out, sid in self.choices and not is_swbf2()))
            self.progress.add(self.length[sid])
            return False
        stream, key, report = outcome
        if report is None:
            self.busy_segments.add((stream, key))
            self.spent_on["again"] += 1
            return True
        self.rows["segment"][index] = (stream, key, report)
        self.progress.add(self.segment_length[stream, key])
        return False

    def say(self, line):
        print(self.tag + line, flush=True)

    def finish(self):
        """Every item made: the battle's records in their order and its manifest written."""
        result = self.result
        if self.only != "streams":
            for index in sorted(self.rows["sample"]):
                sid, row = self.rows["sample"][index]
                result["samples"][sid] = row
            fallbacks = sum(1 for r in result["samples"].values() if r["fallback"])
            self.say(f"samples {self.made['sample']} made, {self.reused['sample']} made before: {fallbacks} fall back")
        if self.only != "samples":
            for index in sorted(self.rows["segment"]):
                stream, key, report = self.rows["segment"][index]
                result["streams"].setdefault(stream, {})[key] = report
            self.retire_streams()
            self.say(f"stream segments {self.made['segment']} made, {self.reused['segment']} made before")
        write_json(self.result_path, result)
        # A mod's working folder is gone before anything verifies it.
        if not MOD_SOUND:
            health.remember_encodes(OUT.parent.parent, self.verified)
        self.bank = b""
        self.say(f"wrote {self.out} in {time.time() - self.started:.0f} s")
        spent = self.spent_on
        self.say(f"Enhanced sound took {spent['runs']} item runs, {spent['seconds']:.0f} s of the workers' time, "
                 f"{spent['processes']} encoder processes; waited {spent['lock']:.0f} s for other battles' items "
                 f"({spent['again']} handed back) and {getattr(self, 'held', 0.):.0f} s for memory with a worker free "
                 f"({getattr(self, 'held_free', 0.):.0f} s of it for the memory free now){self.plan}")


    def retire_streams(self):
        """The battle plays the shared streams. A library made before that has a link (or a copy) of each in
        the battle's folder, which a reader takes first: one that is no longer the shared file (made again
        since) goes, and so does a surround copy its segment no longer has. The others are left as they are."""
        root = OUT.parent.parent
        try:
            folder = health.ordinary_path(root, (self.out / "streams").relative_to(root))
        except (OSError, ValueError):
            return
        own = health.listing(folder)
        if not own:
            return
        for stream, segments in self.result["streams"].items():
            for key, report in segments.items():
                named = {file.removeprefix("streams/"): source
                         for file, source in zip(report["files"].values(), segment_files(report, OUT).values())}
                old = [name for name, source in named.items()
                       if name in own and health.stamp(source) not in (own[name], [None, None])]
                if report.get("kind") == "music":
                    old += [name for name in (f"{stream}/{key}.{layout}.opus" for layout in LAYOUTS)
                            if name in own and name not in named]
                for name in old:
                    try:
                        path = health.ordinary_path(root, (folder / name).relative_to(root))
                    except (FileNotFoundError, ValueError):
                        continue
                    unlink(path, missing_ok=True)


def private_input(fd=0):
    """Windows: the pipe on fd moved to a private descriptor no child is given, and NUL put in its
    place as this process's standard input; the private descriptor. Every process started from the
    service (its workers, their encoders) is handed its standard handles, even without inheriting
    any, and a process whose standard input is a pipe that another one is waiting to read from
    stops at its start (finding out what kind of file it was given) until that read ends: with the
    requests read by a waiting thread, preview 398's workers never started on Windows and the
    service made nothing, its preparation stuck on the sound for good."""
    try:
        private = os.dup(fd)  # not inheritable
    except OSError:
        return fd  # no standard input at all: nothing to read, nothing a child could be given
    null = os.open(os.devnull, os.O_RDONLY)
    try:
        os.dup2(null, fd)
    finally:
        os.close(null)
    if fd == 0:
        try:
            import ctypes
            import msvcrt
            # dup2 sets the process's standard input too; said again, in case a runtime does not.
            ctypes.windll.kernel32.SetStdHandle(-10, msvcrt.get_osfhandle(0))  # STD_INPUT_HANDLE
        except (OSError, AttributeError, ValueError):
            pass
    return private


class Requests:
    """The service's standard input a line at a time: get(block) gives the next nonblank line, ""
    when none has come (without block) and None once it has closed. It is read in the service's own
    thread and never by a read left waiting: on POSIX through select (the workers are forked from
    this process, and a thread waiting inside a read could hold something a forked worker then
    waits on forever); on Windows from a private copy of the pipe (private_input), by looking
    how much is waiting in it first (a pipe a read waits on stops other processes that touch it)."""

    def __init__(self, fd=0):
        self.lines, self.held, self.closed = deque(), b"", False
        self.pipe = os.name == "nt"
        self.fd = private_input(fd) if self.pipe else fd

    def _take(self, chunk):
        if not chunk:
            self.closed = True
            chunk, self.held = self.held + b"\n", b""
        self.held += chunk
        *lines, self.held = self.held.split(b"\n")
        self.lines.extend(line.decode("utf-8", "replace") for line in lines if line.strip())

    def _waiting(self):
        """Windows: the bytes waiting in the pipe (b"" once it has closed), None when none yet. A
        standard input that is not a pipe (a file, in a run by hand) is read as it is."""
        if self.pipe:
            import _winapi
            import msvcrt
            try:
                count = _winapi.PeekNamedPipe(msvcrt.get_osfhandle(self.fd))[0]
            except BrokenPipeError:
                return b""
            except OSError as error:
                if getattr(error, "winerror", None) in (109, 232):  # broken pipe, pipe being closed
                    return b""
                self.pipe = False
            else:
                return os.read(self.fd, count) if count else None
        try:
            return os.read(self.fd, 1 << 16)
        except OSError:
            return b""

    def get(self, block):
        if os.name == "nt":
            while not self.lines and not self.closed:
                chunk = self._waiting()
                if chunk is None:
                    if not block:
                        return ""
                    time.sleep(0.05)
                    continue
                self._take(chunk)
            return self.lines.popleft() if self.lines else None
        import select
        while not self.lines and not self.closed:
            ready, _, _ = select.select([self.fd], [], [], None if block else 0)
            if not ready:
                return ""
            try:
                chunk = os.read(self.fd, 1 << 16)
            except OSError:
                chunk = b""
            self._take(chunk)
        return self.lines.popleft() if self.lines else None


def serve(args, limit):
    """--serve: the Enhanced sound of the battles named on standard input, one JSON line each
    ({"battle": its name, "session": the stream session or null}), all through one pool of workers
    within one memory limit. A battle's items join the queue as it comes, so its first ones run
    beside the last ones of the battle before it, and one set of workers serves every battle. Each
    battle ends with an @@ line {"event": "battle", "battle": name, "ok": true or false, "tail": the
    lines that say why}; its progress lines name it. Standard input closing ends the service (the
    preparation is done or was stopped). A worker the system ended fails every battle in hand and
    ends it, for the preparation to start it again with less at once."""
    requests = Requests()

    def ended(battle, error):
        name = battle if isinstance(battle, str) else battle.sublevel
        tail = []
        if error is not None:
            tail = [line for part in traceback.format_exception(error) for line in part.rstrip().splitlines()][-12:]
            print(f"[{name}] " + (tail[-1] if tail else "failed"), flush=True)
        print("@@" + json.dumps({"event": "battle", "battle": name, "ok": error is None, "tail": tail}), flush=True)

    def arrivals(block):
        battles = []
        while True:
            line = requests.get(block and not battles)
            if line == "":
                return battles
            if line is None:
                return battles or None
            try:
                request = json.loads(line)
                name = str(request["battle"])
            except (ValueError, TypeError, KeyError) as error:
                print(f"Enhanced sound: a request it could not read ({error}): {line.strip()[:200]}", flush=True)
                continue
            try:
                if not (PUBLIC / name / "sound.json").exists():
                    raise FileNotFoundError(f"no {PUBLIC / name / 'sound.json'}: run tools/extract.py first")
                session = Path(request["session"]) if request.get("session") else None
                started = time.monotonic()
                battle = Battle(name, data, session, named=True)
                battle.plan = f" (service: {plan})"
                battles.append(battle)
                battle.say(f"taken: {battle.made['segment']} stream segments and {battle.made['sample']} samples to make, "
                           f"{battle.reused['segment'] + battle.reused['sample']} made before "
                           f"(looked over in {time.monotonic() - started:.1f} s)")
            except Exception as error:  # noqa: BLE001 - that battle fails, the service goes on
                ended(name, error)

    def heartbeat(state):
        """A line in the preparation's log about every minute while the stage runs: one player's log
        then says whether it moves, and if not what it waits for."""
        free = state["free"]
        print(f"Enhanced sound: {state['running']} items running within {state['limit'] // zero_memory.MB} MB, "
              f"{state['queued']} queued in {state['groups']} battles"
              + (f", the next waiting for memory ({'the memory free now' if state['held'] == 'free' else 'the limit'})"
                 if state["held"] else "")
              + (f", {free // zero_memory.MB} MB free (lowest {state['lowest'] // zero_memory.MB} MB)" if free is not None else "")
              + f", an item ended {state['idle']:.0f} s ago" + (starting[0].status() if starting else ""), flush=True)

    starting = []  # the workers' start (WorkersUp), once the pool exists

    import multiprocessing
    total, free = zero_memory.memory()
    # The limit the service was given is what was free when it started, beside whatever else ran
    # then (textures, the HUD); it widens towards `most` as that memory comes back (grow).
    most = max(limit, args.memory_most_mb * zero_memory.MB)
    workers = service_workers(args.jobs, limit, args.least)
    plan = f"{workers} worker{'s' if workers != 1 else ''} within {limit // zero_memory.MB} MB"
    print(f"Enhanced sound service up: {plan} ({multiprocessing.get_start_method()}"
          + (f", {args.jobs} asked" if workers < args.jobs else "") + "), "
          + ("music in stereo, 5.1 and 7.1, " if SURROUND else "music in stereo only, ")
          + (f"up to {service_workers(args.jobs, most, args.least)} within {most // zero_memory.MB} MB as memory frees up, " if most > limit else "")
          + (f"{free // zero_memory.MB} MB free of {total // zero_memory.MB} MB, " if free and total else "")
          + f"{zero_memory.reserve() // zero_memory.MB} MB kept free", flush=True)

    def grow(used):
        """The limit as the memory free now allows: what is free plus what the running items are
        planned to hold, less the reserve; never under the start's plan, never over `most`."""
        room = zero_memory.available()
        return limit if room is None else max(limit, min(most, zero_memory.budget(room + used)))

    # Workers past those the start's limit runs start only once items need them (where workers are
    # fresh processes; a forked pool starts them all, sharing the service's memory).
    if multiprocessing.get_start_method() == "fork":
        load_libraries()  # before the workers fork: they share them with this process
    with StreamFiles(PUBLIC / "streams") as data, ProcessPoolExecutor(service_workers(args.jobs, most, args.least)) as pool:
        starting.append(WorkersUp(pool, workers))
        zero_memory.run_groups(pool, arrivals, ended, limit, most=service_workers(args.jobs, most, args.least), report=heartbeat,
                               grow=grow if most > limit else None, least=max(1, min(args.least, args.jobs)))
    return 0


def service_workers(jobs, limit, least=None):
    """The workers the service starts: no more than items its memory limit lets run at once (each
    planned at least ITEM_MB), as more would only wait, and where workers start as fresh processes
    (Windows, macOS) each holds an interpreter and libraries of its own while it waits. At least
    LEAST (the cores permitting): a tight plan still runs that many while the memory free allows."""
    return max(1, min(jobs, LEAST if least is None else least), min(jobs, limit // (ITEM_MB * zero_memory.MB)))


# The items a tight memory plan still runs at once while the memory free now keeps the reserve.
LEAST = 3


def ready():
    """A worker's first task: the items' libraries loaded; its process id."""
    load_libraries()
    return os.getpid()


class WorkersUp:
    """Every worker started at once, each loading the libraries as its first task, and nothing waits
    for them: the first battle's items go to whichever is ready first. The log says when the first is
    ready and when all are (and the minute lines, until then, how many are): a worker that never
    starts can no longer pass for a service at work."""

    def __init__(self, pool, jobs):
        self.jobs, self.started, self.done, self.pids = jobs, time.monotonic(), 0, set()
        self.lock = threading.Lock()
        for _ in range(jobs):
            pool.submit(ready).add_done_callback(self._answer)

    def _answer(self, future):
        with self.lock:
            self.done += 1
            if future.exception() is None:
                self.pids.add(future.result())
            seconds = time.monotonic() - self.started
            if self.done == 1:
                print(f"Enhanced sound: first worker ready after {seconds:.1f} s", flush=True)
            if self.done == self.jobs:
                print(f"Enhanced sound: workers ready after {seconds:.1f} s ({len(self.pids)} of {self.jobs} "
                      f"answered, the rest busy already)", flush=True)

    def status(self):
        """'' once all answered, else how many have."""
        with self.lock:
            return "" if self.done == self.jobs else f", workers ready {self.done} of {self.jobs}"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("sublevel", nargs="?", default="nab2cw")
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 4)
    parser.add_argument("--only", choices=["samples", "streams"])
    parser.add_argument("--stream-session", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--repair-streams", action="store_true", help="repair incomplete prepared Opus streams")
    parser.add_argument("--limit", type=int, default=0, help="process only this many items of each kind (a quick look)")
    parser.add_argument("--memory-most-mb", type=int, default=0, help=argparse.SUPPRESS)
    parser.add_argument("--least", type=int, default=LEAST, help=argparse.SUPPRESS)
    parser.add_argument("--memory-mb", type=int, default=0,
                        help="the memory its workers may plan with (default: what is free, less a reserve)")
    parser.add_argument("--plan-streams", nargs="+", metavar="BATTLE", help=argparse.SUPPRESS)
    parser.add_argument("--serve", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    limit = args.memory_mb * zero_memory.MB if args.memory_mb > 0 else int(zero_memory.budget() * zero_memory.width())
    if args.plan_streams:
        plan_stream_settings(args.stream_session, args.plan_streams)
        return 0
    if args.repair_streams:
        if not os.access(OUT, os.W_OK):
            return 0
        manifests_ok = restore_battle_manifests()
        record = health.load(OUT.parent.parent)
        previous = record.get("enhanced", {})
        current = health.inputs(PUBLIC, enhanced=True)
        changed = {name for name in current.keys() | previous.keys() if previous.get(name) != current.get(name)}
        if not previous or any(not name.startswith("enhanced/") or name.endswith("/manifest.json") for name in changed):
            changed = None
        samples_ok = True
        try:
            if changed is None or changed:
                samples_ok = repair_samples(changed=changed)
        except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError, subprocess.SubprocessError) as error:
            samples_ok = False
            print(f"Enhanced Sound sample repair deferred: {error}", flush=True)
        from prepare import emit
        def progress(bank):
            emit("step", key="sound:enhanced", status="running", phase="extra", weight=1,
                 label="Verifying Enhanced Sound", detail=f"Verifying Enhanced Sound: {bank}")
        encoded, linked = repair_streams(progress, record=record)
        print(f"Enhanced Sound repair: {encoded} streams encoded, {linked} battle files restored", flush=True)
        return int(not (manifests_ok and samples_ok) or bool(record["failedStreams"]))
    if args.serve:
        return serve(args, limit)
    src = PUBLIC / args.sublevel / "sound.json"
    if not src.exists():
        print(f"no {src}: run tools/extract.py first", file=sys.stderr)
        return 1
    errors = []
    with StreamFiles(PUBLIC / "streams") as data, ProcessPoolExecutor(args.jobs) as pool:
        given = [Battle(args.sublevel, data, args.stream_session, args.only, args.limit)]
        zero_memory.run_groups(pool, lambda block: [given.pop()] if given else None,
                               lambda battle, error: errors.append(error), limit, most=args.jobs)
    if errors and errors[0] is not None:
        raise errors[0]
    return 0


if __name__ == "__main__":
    sys.exit(main())
