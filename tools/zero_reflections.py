"""SWBF2 reflection maps for actor sidecars and grouped world/model materials."""

import hashlib
import json

from zero_model import SWBF2_ENV_MAP, SWBF2_GLOW, SWBF2_NORMAL, SWBF2_SPECULAR
from zero_paths import write_text_lf
from zero_texture import write_png


def _lookup(name, material, cubes):
    name = name.lower()
    required = SWBF2_ENV_MAP | SWBF2_SPECULAR | SWBF2_NORMAL
    if not name or material.get("swbf2Flags", 0) & (required | SWBF2_GLOW) != required:
        return None
    return cubes.get(name) or cubes.get(name.removesuffix(".tga"))


def cube(part, cubes):
    """Resolve a slot 3 name in the same archive scope as the body."""
    return _lookup(part.get("environment", ""), part["material"], cubes)


def mark_surfaces(parts):
    """Keep distinct slots separate when grouping by the complete material."""
    for part in parts:
        if part.get("environment"):
            part["material"].update(environment=part["environment"], sourceBump=part.get("sourceBump", ""))


def write_surfaces(out, groups, cubes):
    """Only decode cubes referenced by emitted surfaces. Use a separate
    folder and a content-specific table key, so a same-named diffuse image
    or another side's reflection cannot shadow the selected cube."""
    images = {}
    for group in groups:
        for record in group:
            material = record.get("material") or {}
            material.pop("environmentAtlas", None)
            faces = _lookup(material.get("environment", ""), material, cubes)
            if faces:
                if faces not in images:
                    (out / "reflections").mkdir(parents=True, exist_ok=True)
                    images[faces] = _atlas(out / "reflections", faces)
                material["environmentAtlas"] = images[faces]
    return {name: f"reflections/{name}" for name in images.values()}


def _atlas(out, faces):
    # Row-major 3 x 2 tiles in FACE order. Both model shaders project the
    # reflected world direction and clamp filtering to the selected tile.
    size = faces[0].width
    stride = 4 * size
    pixels = bytearray()
    for start in (0, 3):
        for y in range(size):
            for face in faces[start:start + 3]:
                pixels.extend(face.rgba[y * stride:(y + 1) * stride])
    # Same spelling can denote different images in two mission archives.
    name = f"env-{hashlib.sha256(pixels).hexdigest()}.png"
    write_png(out / name, size * 3, size * 2, pixels)
    return name


def write(out, model, parts, cubes):
    """Called after write_actor, with that actor's exact part order."""
    path = out / f"{model}.env.json"
    if not any(p.get("environment") for p in parts):
        path.unlink(missing_ok=True)
        return
    images = {}
    records = []
    for part in parts:
        if not part.get("environment"):
            records.append(None)
            continue
        record = {"slot3": part["environment"], "slot1": part.get("sourceBump", ""),
                  "render": part["render"], "tangents": bool(part.get("tangents"))}
        faces = cube(part, cubes)
        if faces:
            if faces not in images:
                images[faces] = _atlas(out, faces)
            record["atlas"] = images[faces]
        records.append(record)
    write_text_lf(path, json.dumps({"version": 1, "parts": records}))
