#!/usr/bin/env python3
"""Synthetic input for the Enhanced sound stage benchmark (no game files).

    python gen.py OUT [--battles 8] [--scale 0.25] [--seed 1]

Writes OUT/audio/ shaped like what tools/enhance_audio.py reads for the 2005 game
(BFE_FAMILY=swbf2): per battle a sound.json and bank.bin (16-bit samples), and
shared streams under audio/streams/ (<name>.json index and <name>.bin of Xbox
IMA ADPCM). Every sound is made here from noise and tones; only the shape
follows a prepared 2005 library in round numbers: a few hundred short samples
per battle (most under 2 s, mostly 22050 Hz, many shared between battles),
thousands of short mono voice segments at slightly odd rates, an era's stereo
music of about 85 segments of up to 154 s, and per map a stream of two stereo
substreams (four channels) of 60 to 191 s. --scale shortens the counts (not
the lengths) for a quicker run. The same arguments give the same bytes on
every system.
"""

import argparse
import json
import math
import sys
from pathlib import Path

import numpy as np

TOOLS = Path(__file__).resolve().parents[3] / "tools"
sys.path.insert(0, str(TOOLS))

STEPS = np.array((
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97,
    107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796,
    876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871,
    5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623,
    27086, 29794, 32767), dtype=np.int32)
INDEX_STEP = np.array((-1, -1, -1, -1, 2, 4, 6, 8), dtype=np.int32)
INTERLEAVE = 36864

# Bus, group and name words tools/enhance_audio.py reads a sample's kind from.
KIND_TAGS = {
    "weapons": {"Group": "0x3f7baeb6"},
    "explosions": {"label": "synth_exp"},
    "foley": {"label": "synth_step"},
    "voice": {"Bus": "0x3b13aa4b"},
    "ambience": {"Bus": "0xaebbad4d", "Looping": 1},
    "interface": {"label": "synth_zoom"},
    "effects": {},
}
KIND_SHARE = (("weapons", .33), ("foley", .2), ("voice", .14), ("explosions", .1), ("ambience", .1),
              ("interface", .05), ("effects", .08))


def adpcm_encode(x):
    """One channel of int16 samples (a multiple of 64) to Xbox IMA ADPCM: per 64-frame block a header
    (first sample, step index) and 63 codes, every block encoded at once (each starts from its own
    header). Returns (headers (n, 2), codes (n, 64) with the last code 0)."""
    blocks = x.reshape(-1, 64).astype(np.int32)
    n = blocks.shape[0]
    spread = np.median(np.abs(np.diff(blocks, axis=1)), axis=1)
    index = np.clip(np.searchsorted(STEPS, spread * 1.5), 0, 88).astype(np.int32)
    first = index.copy()
    pred = blocks[:, 0].copy()
    codes = np.zeros((n, 64), dtype=np.uint8)
    for k in range(1, 64):
        step = STEPS[index]
        diff = blocks[:, k] - pred
        sign = diff < 0
        d = np.abs(diff)
        c = np.zeros(n, dtype=np.int32)
        hit = d >= step
        c |= hit * 4
        d = d - step * hit
        hit = d >= (step >> 1)
        c |= hit * 2
        d = d - (step >> 1) * hit
        c |= (d >= (step >> 2)) * 1
        delta = (step >> 3) + np.where(c & 1, step >> 2, 0) + np.where(c & 2, step >> 1, 0) + np.where(c & 4, step, 0)
        pred = np.clip(np.where(sign, pred - delta, pred + delta), -32768, 32767)
        index = np.clip(index + INDEX_STEP[c], 0, 88)
        codes[:, k - 1] = c | (sign * 8)
    return np.stack([blocks[:, 0], first], axis=1), codes


def adpcm_bytes(channels):
    """Channels (equal lengths, multiples of 64 frames) to interleaved Xbox ADPCM blocks of 36 bytes per
    channel: every channel's 4-byte header, then 8 groups of 4 bytes per channel."""
    encoded = [adpcm_encode(c) for c in channels]
    n = encoded[0][0].shape[0]
    count = len(channels)
    out = np.zeros((n, 36 * count), dtype=np.uint8)
    for c, (heads, codes) in enumerate(encoded):
        sample = heads[:, 0].astype(np.int16).view(np.uint16)
        out[:, 4 * c] = sample & 0xff
        out[:, 4 * c + 1] = sample >> 8
        out[:, 4 * c + 2] = heads[:, 1]
        packed = (codes[:, 0::2] | (codes[:, 1::2] << 4)).astype(np.uint8)  # (n, 32)
        for group in range(8):
            base = 4 * count + (group * count + c) * 4
            out[:, base:base + 4] = packed[:, group * 4:group * 4 + 4]
    return out.tobytes()


def smooth(x, width):
    if width <= 1:
        return x
    kernel = np.ones(width) / width
    return np.convolve(x, kernel, mode="same")


def signal(rng, kind, frames, rate):
    """Noise and tones of `frames` at `rate` that sound roughly like the kind (float, about -12 dBFS)."""
    t = np.arange(frames) / rate
    noise = rng.standard_normal(frames)
    if kind in ("weapons", "explosions", "foley", "interface", "effects"):
        decay = np.exp(-t * rng.uniform(3, 20))
        tone = np.sin(2 * np.pi * rng.uniform(60, 900) * t)
        y = (smooth(noise, int(rng.integers(1, 6))) * .7 + tone * .3) * decay
    elif kind == "voice":
        f0 = rng.uniform(95, 230) * (1 + .03 * np.sin(2 * np.pi * 5 * t))
        phase = 2 * np.pi * np.cumsum(f0) / rate
        y = sum(np.sin(h * phase) / h for h in range(1, 9))
        y = y * (.55 + .45 * np.sin(2 * np.pi * rng.uniform(3, 6) * t) ** 2) + smooth(noise, 3) * .05
    elif kind == "music":
        chord = rng.uniform(110, 440) * np.array([1, 1.26, 1.5, 2])
        y = sum(np.sin(2 * np.pi * f * t + rng.uniform(0, 6)) for f in chord) / 4
        y = y * (.6 + .4 * np.sin(2 * np.pi * .25 * t)) + smooth(noise, 8) * .1
    else:  # ambience
        y = smooth(noise, 12) * 2 + np.sin(2 * np.pi * rng.uniform(40, 120) * t) * .2
    peak = np.max(np.abs(y)) or 1.
    return y / peak * .25


def pcm16(y):
    return np.clip(np.round(y * 32767), -32768, 32767).astype(np.int16)


def lengths(rng, count, median, sigma, low, high):
    return np.clip(rng.lognormal(math.log(median), sigma, count), low, high)


class Streams:
    def __init__(self, folder, rng):
        self.folder, self.rng = folder, rng
        folder.mkdir(parents=True, exist_ok=True)

    def mono_or_stereo(self, name, seconds, channels, kind, rates):
        """A stream of one substream: each segment its blocks of `channels` channels."""
        data = bytearray()
        segments = {}
        for i, length in enumerate(seconds):
            rate = int(rates[i])
            blocks = max(1, int(length * rate) // 64)
            chans = [pcm16(signal(self.rng, kind, blocks * 64, rate)) for _ in range(channels)]
            raw = adpcm_bytes(chans)
            segments[f"0x{(0x1000 + i) * 2654435761 % (1 << 32):08x}"] = [len(data), len(raw), blocks * 64, rate]
            data += raw
        self.write(name, channels, 1, 4, segments, data)

    def map_stream(self, name, seconds, kind="ambience"):
        """Two stereo substreams (four channels) interleaved 36,864 bytes at a time, at 44100 Hz."""
        data = bytearray()
        segments = {}
        per_chunk = INTERLEAVE // 72  # blocks of 64 frames
        for i, length in enumerate(seconds):
            blocks = math.ceil(int(length * 44100) / 64 / per_chunk) * per_chunk
            subs = [adpcm_bytes([pcm16(signal(self.rng, kind, blocks * 64, 44100)) for _ in range(2)]) for _ in range(2)]
            raw = bytearray()
            for pos in range(0, len(subs[0]), INTERLEAVE):
                raw += subs[0][pos:pos + INTERLEAVE] + subs[1][pos:pos + INTERLEAVE]
            segments[f"0x{(0x2000 + i) * 2654435761 % (1 << 32):08x}"] = [len(data), len(raw), 2 * blocks * 64, 44100]
            data += raw
        self.write(name, 2, 2, INTERLEAVE, segments, data)

    def write(self, name, channels, substreams, interleave, segments, data):
        (self.folder / f"{name}.bin").write_bytes(bytes(data))
        index = {"name": name, "format": 5, "channels": channels, "substreams": substreams,
                 "substreamInterleave": interleave, "segments": segments}
        (self.folder / f"{name}.json").write_text(json.dumps(index), encoding="utf-8", newline="\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("out", type=Path)
    parser.add_argument("--battles", type=int, default=8)
    parser.add_argument("--scale", type=float, default=0.25)
    parser.add_argument("--seed", type=int, default=1)
    args = parser.parse_args()
    rng = np.random.default_rng(args.seed)
    scale = args.scale
    audio = args.out / "audio"
    streams = Streams(audio / "streams", rng)
    eras = {"cw": ("rep", "cis"), "gcw": ("all", "imp")}
    sides = [side for pair in eras.values() for side in pair]

    # Shared streams: per side a long and a short voice stream, one voice stream of every battle, an
    # era's music.
    vo_rate = lambda count: 22050 + rng.integers(0, 120, count)
    for side in sides:
        count = max(4, round(1150 * scale))
        streams.mono_or_stereo(f"{side}_unit_vo_slow", lengths(rng, count, 1.5, .45, .3, 9), 1, "voice", vo_rate(count))
        count = max(2, round(70 * scale))
        streams.mono_or_stereo(f"{side}_unit_vo_quick", lengths(rng, count, .9, .35, .3, 2.1), 1, "voice", vo_rate(count))
    count = max(3, round(200 * scale))
    streams.mono_or_stereo("global_vo_slow", lengths(rng, count, 2.0, .45, .5, 5.5), 1, "voice", vo_rate(count))
    for era in eras:
        count = max(3, round(84 * scale))
        seconds = np.clip(rng.normal(95, 35, count), 8, 154)
        seconds[0] = 154
        streams.mono_or_stereo(f"{era}_music", seconds, 2, "music", np.full(count, 44100))

    # Samples: a pool every battle draws from (common, per era, its own), one PCM per id everywhere.
    def sample_ids(prefix, count):
        return [f"0x{(prefix << 24 | i) * 40503 % (1 << 32):08x}" for i in range(count)]

    common = sample_ids(1, max(10, round(150 * scale)))
    era_pool = {era: sample_ids(2 + k, max(20, round(500 * scale))) for k, era in enumerate(eras)}
    meta = {}

    def describe(sid):
        if sid not in meta:
            r = np.random.default_rng(int(sid, 16))
            kinds, shares = zip(*KIND_SHARE)
            kind = kinds[r.choice(len(kinds), p=np.array(shares) / sum(shares))]
            rate = int(r.choice([22050, 44100, 11025, 16000], p=[.88, .1, .01, .01]))
            seconds = float(np.clip(r.lognormal(math.log(.7), .7), .05, 8))
            meta[sid] = (kind, rate, max(64, int(seconds * rate)))
        return meta[sid]

    def pcm_of(sid):
        kind, rate, frames = describe(sid)
        return pcm16(signal(np.random.default_rng(int(sid, 16) + 1), kind, frames, rate)).tobytes()

    battles = []
    for b in range(args.battles):
        era = list(eras)[b % 2]
        name = f"syn{b + 1}{era}"
        battles.append(name)
        folder = audio / name
        folder.mkdir(parents=True, exist_ok=True)
        own = sample_ids(10 + b, max(10, round(100 * scale)))
        picked = common + list(rng.choice(era_pool[era], size=len(era_pool[era]) // 2, replace=False)) + own
        bank = bytearray()
        samples = {}
        objects = []
        names = {}
        for i, sid in enumerate(picked):
            kind, rate, frames = describe(sid)
            pcm = pcm_of(sid)
            samples[sid] = [len(bank), frames, rate]
            bank += pcm
            tags = KIND_TAGS[kind]
            prop = f"0x{(0x5000000 + b * 100000 + i) * 2246822519 % (1 << 32):08x}"
            obj = {"type": "SoundProperties", "Name": prop, "SampleList": [[sid, 1.0]]}
            obj.update({k: v for k, v in tags.items() if k != "label"})
            if "label" in tags:
                names[prop] = f"{tags['label']}_{i}"
            objects.append(obj)
        map_stream = f"syn{b + 1}"
        count = max(1, round(3 * min(1., scale * 2)))
        seconds = np.clip(rng.normal(110, 40, count), 60, 180)
        if b == 1:
            seconds[0] = 191
        streams.map_stream(map_stream, seconds)
        objects.append({"type": "SoundStream", "Name": f"0x{0x600 + b:08x}", "Stream": f"{era}_music"})
        objects.append({"type": "SoundStreamProperties", "Name": f"0x{0x700 + b:08x}", "Stream": map_stream, "Looping": 1})
        stream_names = [f"{side}_unit_vo_{speed}" for side in eras[era] for speed in ("quick", "slow")]
        stream_names += [map_stream, f"{era}_music", "global_vo_slow"]
        manifest = {"sublevel": name, "map": f"syn{b + 1}", "sides": list(eras[era]), "objects": objects,
                    "samples": samples, "streams": sorted(stream_names), "mission": {}, "classes": {},
                    "world": {"emitters": []}, "names": names}
        (folder / "sound.json").write_text(json.dumps(manifest), encoding="utf-8", newline="\n")
        (folder / "bank.bin").write_bytes(bytes(bank))
    (audio / "index.json").write_text(json.dumps({"maps": {}, "missions": {}}), encoding="utf-8", newline="\n")
    (args.out / "battles.json").write_text(json.dumps(battles), encoding="utf-8", newline="\n")
    total = sum(json.loads(p.read_text())["segments"].__len__() for p in (audio / "streams").glob("*.json"))
    print(json.dumps({"battles": len(battles), "unique_samples": len(meta), "segments": total,
                      "sample_refs": sum(len(json.loads((audio / n / "sound.json").read_text())["samples"]) for n in battles)}))


if __name__ == "__main__":
    main()
