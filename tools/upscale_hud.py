#!/usr/bin/env python3
"""Faithfully enlarge extracted HUD art to lossless WebP; never trace glyphs.

Enlarges every font page, the textures named like HUD art (hud*, *_icon,
map_mask, flag_icon), and the textures common.json lists in rasterHud (the
spawn screen's windows, room and logos).

An atlas the folder's manifest already lists (its name carries its source's
digest and the scale) is kept, not made again: the menus' step makes them and
the HUD step only adds what is missing. The rest are made side by side.

Requires Pillow. Outputs are private, derived assets under public/common/.
"""
import argparse
import hashlib
import json
import os
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from PIL import Image
from zero_retry import replace


def enlarge(image, scale):
    # Filter premultiplied color so hidden RGB in transparent texels cannot
    # produce dark fringes. Retain the original graded coverage of tiny type.
    return image.convert("RGBa").resize(
        (image.width * scale, image.height * scale), Image.Resampling.LANCZOS
    ).convert("RGBA")


def made_before(output):
    """The atlases the folder's manifest lists whose files are there (written before the manifest was)."""
    try:
        previous = json.loads((output / "manifest.json").read_text(encoding="utf-8"))
        records = previous["textures"]
    except (OSError, ValueError, KeyError, TypeError):
        return {}
    if not isinstance(records, dict):
        return {}
    return {relative: record for relative, record in records.items()
            if isinstance(record, dict) and isinstance(record.get("file"), str) and (output / record["file"]).is_file()}


def make(common, output, name, relative, scale, before):
    """One atlas: (relative, its manifest record)."""
    source = common / relative
    data = source.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    filename = f"{name}-{digest[:12]}-{scale}x.webp"
    kept = before.get(relative)
    if kept and kept.get("file") == filename and kept.get("sha256") == digest:
        return relative, {"file": filename, "width": kept["width"], "height": kept["height"], "sha256": digest}
    with Image.open(source) as original:
        image = original.convert("RGBA")
    result = enlarge(image, scale)
    part = output / f".{filename}.{os.getpid()}.tmp"
    result.save(part, "WEBP", lossless=True, exact=True, method=6)
    replace(part, output / filename)
    return relative, {"file": filename, "width": image.width, "height": image.height, "sha256": digest}


# Atlases made at once: each holds its 4x image and the encoder's buffers (a 1024x1024 font page is 64 MB
# enlarged), so a few at a time whatever the cores (fifty at once took the shared step from 208 MB to 1.3 GB).
MOST_AT_ONCE = 4


def usable_cores():
    """The cores this process may run on (its CPU set where the system says), not every core there is."""
    try:
        return len(os.sched_getaffinity(0))
    except (AttributeError, OSError):
        return os.cpu_count() or 1


def convert(common, scale=4, jobs=None):
    common = Path(common)
    data = json.loads((common / "common.json").read_text(encoding="utf-8"))
    output = common / "raster-hud"
    output.mkdir(parents=True, exist_ok=True)
    pages = {page for font in data.get("fonts", {}).values() for page in font["pages"]}
    names = pages | {name for name in data["textures"] if name.startswith("hud") or name.endswith("_icon") or name in ("map_mask", "flag_icon")}
    names |= set(data.get("rasterHud", []))
    before = made_before(output)
    wanted = [(name, data["textures"][name]) for name in sorted(names) if data["textures"].get(name)]
    manifest = {"version": 1, "scale": scale, "textures": {}}
    # Pillow lets go of the interpreter while it resizes and encodes: the atlases are made side by side.
    with ThreadPoolExecutor(max(1, jobs or min(MOST_AT_ONCE, usable_cores()))) as pool:
        made = list(pool.map(lambda item: make(common, output, *item, scale, before), wanted))
    for relative, record in made:
        manifest["textures"][relative] = record
    (output / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    print(f"  raster HUD: {len(manifest['textures'])} lossless WebP atlases at {scale}x", flush=True)
    return manifest


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--common", type=Path, default=Path("public/common"))
    parser.add_argument("--scale", type=int, choices=(2, 4), default=4)
    parser.add_argument("--jobs", type=int, help="atlases made at once (default: one per core, at most MOST_AT_ONCE)")
    args = parser.parse_args()
    convert(args.common, args.scale, args.jobs)
