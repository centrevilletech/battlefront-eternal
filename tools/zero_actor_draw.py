"""2005 soldier presentation data outside the simulation's single-joint actor files."""

import array
import hashlib
import json
import math
import sys


def write_attributes(out, name, body, bones, vertices):
    """A single JSON line describes streams in the little-endian bytes after it.

    Vertex counts follow the material parts, including those that need no
    extra streams. A stock sidecar can survive a mod replacing just the actor:
    bind these streams to the exact vertex buffer they accompany.
    """
    data = bytearray()

    def stream(kind, values):
        start = len(data)
        packed = array.array(kind, values)
        if sys.byteorder != "little":
            packed.byteswap()
        data.extend(packed.tobytes())
        return start

    parts = []
    for part in body:
        count = len(part["positions"])
        entry = {"vertexCount": count}
        parts.append(entry)
        joints, weights = part.get("skinJoints"), part.get("skinWeights")
        if joints is None and weights is None:
            continue
        if (not joints or not weights or len(joints) != count * 3 or len(weights) != count * 3
                or any(j < 0 or j >= bones for j in joints)
                or any(not math.isfinite(w) or not 0 <= w <= 1 for w in weights)
                or any(abs(sum(weights[i:i + 3]) - 1) > 1e-4 for i in range(0, len(weights), 3))):
            raise ValueError(f"{name}: invalid actor skin influences")
        entry.update(influencesPerVertex=3, vertexStreams={
            "joints": stream("I", joints), "weights": stream("f", weights),
        })

    # The actor has one shared vertex array. Unmarked groups have neutral
    # tint and no tangent basis, even between two groups with those streams.
    attributes = {}
    for key, target in (("tints", "vertexTint"), ("tangents", "tangent"), ("binormals", "binormal")):
        values = [p.get("colors") if key == "tints" and p.get("colorKind") == "tint" else p.get(key)
                  for p in body]
        if not any(values):
            continue
        tint = key == "tints"
        default = (1.,) * 4 if tint else (0.,) * 3
        rows = (row for p, rows in zip(body, values) for row in (rows or [default] * len(p["positions"])))
        flat = (x for row in rows for x in row)
        attributes[target] = stream("B", (round(x * 255) for x in flat)) if tint else stream("f", flat)

    path = out / f"{name}.draw"
    if not data:
        path.unlink(missing_ok=True)
        return
    header = {"vertices": hashlib.sha256(vertices).hexdigest(), "parts": parts, "attributes": attributes}
    with path.open("wb") as f:
        f.write(json.dumps(header, separators=(",", ":")).encode() + b"\n")
        f.write(data)


def write_addons(units, models, skeletons, out, used_textures, cubes):
    """Keep each soldier's existing ODF model, animation and joint on its class.
    Share the accessory's own actor (and local bind transforms) across classes.
    """
    from extract import write_actor
    import zero_reflections
    from zero_model import material_textures

    written = set()
    for unit in units.values():
        if unit["base"] != "soldier":
            continue
        props = {k.lower(): v for k, v in unit["properties"]}
        name = (props.get("geometryaddon") or "").strip().lower()
        if not name or name in written or name == "rep_addon_blank":
            continue
        if name not in models or name not in skeletons or any(c in name for c in "/\\:"):
            print(f"  {unit['class']}: missing accessory {name!r}", flush=True)
            continue
        actor = write_actor(models, skeletons, name, out / "addons", swbf2=True)
        if actor:
            zero_reflections.write(out / "addons", name, models[name], cubes)
            written.add(name)
            used_textures.update(name for p in actor["parts"] for name in material_textures(p))
