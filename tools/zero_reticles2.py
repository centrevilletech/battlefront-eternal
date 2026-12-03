"""The 2005 aiming reticle's models as outlines, for the Enhanced reticle drawn sharp at any size.

    python3 tools/zero_reticles2.py        # writes reticles/shapes.json in BFE_CONTENT_DIR's 2005 tree

The 2005 HUD draws its reticle (the arcs, their outline, the centre mark, the hit and critical hit marks)
from small flat models in ingame.lvl. The battle interface step keeps each as a picture about 128 pixels
across (zero_hud_icon.raster), which Classic draws as the game's own size allows. This writes the same
models' triangles, in exactly those pictures' pixel frames, so the Enhanced reticle is drawn from the
outlines at the screen's own size. Nothing is copied but the shapes' corners, read from the player's own
copy. A copy without the models gets a file with no shapes: the reticle is then drawn from the pictures.
"""

import json
import sys
from pathlib import Path

import zero_hud_icon
from zero_battle_ui2 import _resource
from zero_hud2 import ArchiveBudget, ConfigError, archive_nodes, archive_path, read_archive
from zero_paths import GAME, PUBLIC, write_text_lf
from zero_retry import replace

# The folder and record this writes, beside the 2005 tree's own (listed with its shared files).
FOLDER = "reticles"
MANIFEST = f"{FOLDER}/shapes.json"
VERSION = 1


def wanted(name):
    """Whether a HUD model is part of the aiming reticle."""
    return name.startswith("hud_") and "reticule" in name


def shapes(game=GAME):
    """{picture name: {"size": [w, h], "triangles": [...]}} of the copy at game (its _lvl_pc folder), keyed
    as the battle interface names the models' pictures ("mesh." + model)."""
    path = archive_path(game, "ingame.lvl")
    if not Path(path).is_file():
        return {}
    source = read_archive(path)
    budget = ArchiveBudget()
    found = {}
    for tag, b, e in archive_nodes(source, budget):
        if tag != b"modl":
            continue
        name, fields = _resource(source, b, e, budget)
        if not wanted(name) or "mesh." + name in found:
            continue
        try:
            drawn = zero_hud_icon.outlines(zero_hud_icon.parts(source, fields, budget))
        except ConfigError:
            continue
        if drawn and drawn[2]:
            width, height, triangles = drawn
            found["mesh." + name] = {"size": [width, height], "triangles": triangles}
    return dict(sorted(found.items()))


def write(game=GAME, out=PUBLIC):
    """Writes out/reticles/shapes.json; returns its shapes."""
    found = shapes(game)
    path = Path(out) / MANIFEST
    path.parent.mkdir(parents=True, exist_ok=True)
    part = path.with_suffix(".json.part")
    write_text_lf(part, json.dumps({"version": VERSION, "shapes": found}, separators=(",", ":")) + "\n")
    replace(part, path)
    print(f"  aiming reticle shapes: {len(found)}", flush=True)
    return found


if __name__ == "__main__":
    write()
    sys.exit(0)
