"""The sun the games draw in the sky: each map's `SunFlare` settings, from the
effects config in the map's own archive, written for every map of the copy to
common/sky/suns.json.

A SunFlare is a disc of `Size` in `Color`, a halo of three rings around it
(each a radius and a colour with its alpha, blended from one to the next) and
a glare that spreads from the disc out to `FlareOutSize` while the sun is in
view. Sizes are in 120ths of the distance the sun is drawn at, so a Size of 5
is a disc about 2.4 degrees in radius. `Angle` is two angles in degrees, read
like the sun light's own; the direction written here is the one the light
travels, so the sun stands the opposite way. A map's flare angle need not be
its light's.

The file lists every map of the copy that has one, by the archive's name in
lower case; a map not listed has no sun. A new preparation and content
prepared before this file existed both get it from this tool run by itself
(tools/prepare.py --additions): it reads the settings and writes one small
file. It is only drawn: it is not part of the content fingerprint.
"""

import json
import math
import struct
from pathlib import Path
from uuid import uuid4

from portable_math import cos, sin
from zero_config import configs
from zero_hash import fnv1a
from zero_paths import GAME, PUBLIC, read_archive
from zero_retry import replace

FILE = "common/sky/suns.json"
VERSION = 1

# The two settings of a flare that the shared name table lacks.
FLARE_OUTS = "%08x" % fnv1a("NumFlareOuts")
FLARE_OUT_ALPHA = "%08x" % fnv1a("InitialFlareOutAlpha")


def _numbers(values, count, default):
    found = [v for v in values or [] if isinstance(v, float)][:count]
    return found + list(default[len(found):])


def _ring(values, radius):
    """A halo ring: its radius, then red, green, blue and alpha (255 when left out)."""
    row = _numbers(values, 5, [radius, 255.0, 255.0, 255.0, 255.0])
    return {"radius": row[0], "color": row[1:5]}


def sun_flare(fx_configs):
    """The SunFlare of a map's effects configs with the game's defaults filled
    in, None when the map has none."""
    for config in fx_configs:
        for name, _, entries in config:
            if name != "SunFlare":
                continue
            fields = {entry[0]: entry[1] for entry in entries}
            pitch, yaw = (math.radians(v) for v in _numbers(fields.get("Angle"), 2, [0.0, 0.0]))
            return {
                "direction": [-sin(pitch) * cos(yaw), cos(pitch), -sin(pitch) * sin(yaw)],
                "color": _numbers(fields.get("Color"), 4, [255.0, 255.0, 0.0, 255.0]),
                "size": _numbers(fields.get("Size"), 1, [1.0])[0],
                "flareOutSize": _numbers(fields.get("FlareOutSize"), 1, [0.0])[0],
                "flareOuts": int(_numbers(fields.get(FLARE_OUTS), 1, [40.0])[0]),
                "flareOutAlpha": _numbers(fields.get(FLARE_OUT_ALPHA), 1, [70.0])[0],
                "rings": [
                    _ring(fields.get("HaloInnerRing"), 0.0),
                    _ring(fields.get("HaloMiddleRing"), 5.0),
                    _ring(fields.get("HaloOutterRing"), 40.0),
                ],
                "spikeColor": _numbers(fields.get("SpikeColor"), 4, [255.0, 255.0, 0.0, 128.0]),
                "spikeSize": _numbers(fields.get("SpikeSize"), 1, [0.0])[0],
            }
    return None


def suns(game):
    """{map: its flare} for every map archive of a copy that has one. The maps
    sit one folder down, in a folder named by the planet."""
    found = {}
    folders = sorted((p for p in Path(game).iterdir() if p.is_dir() and len(p.name) == 3), key=lambda p: p.name.lower())
    for folder in folders:
        for path in sorted(folder.iterdir(), key=lambda p: p.name.lower()):
            if path.suffix.lower() != ".lvl" or not path.is_file():
                continue
            try:
                flare = sun_flare(configs(read_archive(path), b"fx__"))
            except (OSError, ValueError, IndexError, struct.error):
                continue
            if flare:
                found[path.stem.lower()] = flare
    return found


def write_suns(game, public):
    """Writes the copy's suns into the content folder `public`, whole or not at all."""
    found = suns(game)
    path = Path(public) / FILE
    path.parent.mkdir(parents=True, exist_ok=True)
    part = path.with_name(f".bfe-suns-{uuid4().hex}.part")
    try:
        part.write_text(json.dumps({"version": VERSION, "maps": found}, sort_keys=True) + "\n", encoding="utf-8", newline="\n")
        replace(part, path)
    finally:
        part.unlink(missing_ok=True)
    print(f"  suns: {len(found)} maps have one", flush=True)
    return True


def main():
    write_suns(GAME, PUBLIC)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
