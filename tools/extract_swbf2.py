"""2005 (Star Wars: Battlefront II) map, side, and common extractors.

Called by tools/extract.py when BFE_FAMILY=swbf2. Keeps the 2004 extraction
pipeline completely separate and untouched, while writing the same prepared
file layout (maps/<map>/, sides/<side>/, common/) extended with optional keys
for 2005-only features (layers, lights, portals, world bounds, full ODF
properties, cloth, combos, animation banks).
"""

import array
import hashlib
import json
import math
import os
import re
import sys
from pathlib import Path
import struct

from portable_math import atan2, cos, sin
from ucfb import child, chunks, cstr_at, iter_all_archives, named_subarchives, root_section
from xform import IDENTITY, mat4, mul, transform_point
import zero_addon
import zero_anim
import zero_reflections
from zero_ai import world_navigation_records
from zero_class_art2 import loose_textures, write_map_art
from zero_config import configs, parse as parse_config, section, value
import zero_family
from zero_font import collect_fonts, incomplete_hud_fonts, normalize_hud_font_keys
from zero_fx import effect, effects, textures as effect_textures
from zero_hash import crc, fnv1a
from zero_locl import localize
from zero_mission2 import (OPENING_MISSIONS, layer_name_parts, merged_assets, mission_archive, mission_assets,
                           opening_manifest)
from zero_model import (
    ADDITIVE,
    BOUNDS as MODEL_BOUNDS,
    HARD_EDGED,
    LIT,
    TRANSPARENT,
    bind_bones,
    collect_models,
    material_textures,
    swbf2_surface,
)
from zero_paths import GAME, PUBLIC, read_archive as map_file, resolve, write_text_lf
from zero_saber import attachment, bladeless_edges, saber_hilts
from zero_scripts2 import identifier_constants, script_chain, script_index, write_if_changed
import zero_swbf2
from zero_vehicle2 import vehicle_pack, vehicle_sections, write_pack
from zero_terrain import parse_terrain
from zero_texture import SWBF2_DECODABLE, collect_textures
from zero_water import parse_water, water_textures
from zero_weather import parse_weather, weather_textures
from zero_world import (
    CYLINDER,
    coll_meshes,
    instance_records,
    place_mesh,
    place_shape,
    prim_shapes,
    regions,
)

# Placed entity bases that are live gameplay objects or non-static world records.
LIVE_OR_SPECIAL_BASES = frozenset({
    "commandpost",
    "armedbuilding",
    "armedbuildingdynamic",
    "destructablebuilding",
    "door",
    "powerupstation",
    "vehiclespawn",
    "flag",
    "remoteterminal",
    "animatedbuilding",
    "animatedprop",
    "shield",
    "hinge",
    "light",
    "soundambiencestatic",
    "soundambiencestreaming",
    "godray",
    "dusteffect",
    "rumbleeffect",
    "pathfollower",
    "hologram",
})

MODELLESS_BASES = frozenset({
    "light",
    "vehiclespawn",
    "soundambiencestatic",
    "soundambiencestreaming",
    "godray",
    "dusteffect",
    "rumbleeffect",
    "pathfollower",
    "hologram",
})

PLAYABLE_SIDE_BASES = frozenset({
    "soldier",
    "walkerdroid",
    "flyer",
    "commandflyer",
    "hover",
    "walker",
    "armedbuilding",
    "armedbuildingdynamic",
    "destructablebuilding",
    "portableturret",
    "turret",
    "commandwalker",
    "droid",
})

# The archives one run has mapped and the classes read from them: a map step reads the same map, armies and
# shared archives for its geometry and again for each mission's sound.
MAPPED = {}
CLASSES = {}


def read_archive(path):
    key = Path(path)
    if key not in MAPPED:
        MAPPED[key] = map_file(path)
    return MAPPED[key]


# Classes whose model the side step also writes as a rig (craftrigs.*): the
# flyers the space battle poses and the ground vehicles the hull pipeline draws.
RIGGED_BASES = ("flyer", "commandflyer", "hover", "walker", "commandwalker")

def _prop_dict(cls):
    """Last value per key from a class's ordered (key, value) props."""
    out = {}
    spellings = {}
    for k, v in (cls or {}).get("props", ()):
        folded = k.lower()
        name = spellings.setdefault(folded, zero_swbf2.ODF_SPELLINGS.get(folded, k))
        out[name] = v
    return out


def _prop_list(cls, key):
    folded = key.lower()
    return [v for k, v in (cls or {}).get("props", ()) if k.lower() == folded]


def _prop(cls, key, default=None):
    vals = _prop_list(cls, key)
    return vals[-1] if vals else default


_NON_GEOM_ATTACH_BASES = frozenset({"bush", "grasspatch", "leafpatch", "light", "godray"})


def _attachments(cls):
    """A class's (attached class, hardpoint) pairs in ODF order: each AttachOdf
    names the class every AttachToHardPoint after it attaches until the next
    AttachOdf."""
    pairs = []
    attached = None
    for key, val in (cls or {}).get("props", ()):
        folded = key.lower()
        if folded == "attachodf":
            attached = val
        elif folded == "attachtohardpoint" and attached:
            pairs.append((attached, val))
    return pairs


def _upright_xfrm(m):
    """An attached prop's 12-float XFRM from its hardpoint matrix, standing
    upright: the hardpoint gives position and yaw, not tilt."""
    fx, fz = m[8], m[10]
    span = math.sqrt(fx * fx + fz * fz)
    if span < 1e-6:
        fx, fz = m[0], m[2]
        span = math.sqrt(fx * fx + fz * fz) or 1.0
        fx, fz = -fz / span, fx / span
    else:
        fx, fz = fx / span, fz / span
    return [fz, 0.0, -fx, 0.0, 1.0, 0.0, fx, 0.0, fz] + list(m[12:15])


def _hardpoints(rec, classes, skeletons):
    """Resolved attachment classes and their full world-space transforms."""
    cls = classes.get(rec["class"].lower())
    pairs = _attachments(cls)
    if not pairs:
        return
    model = _prop(cls, "GeometryName", rec["class"])
    skeleton = skeletons.get(str(model).lower())
    if not skeleton:
        return
    hp_index = {n.lower(): i for i, n in enumerate(skeleton["names"])}
    matrix = mat4(rec["xfrm"])
    for attached, hardpoint in pairs:
        kind = attached.strip().lower().removesuffix(".odf")
        idx = hp_index.get(hardpoint.strip().lower())
        if kind in classes and idx is not None:
            yield kind, mul(matrix, skeleton["model"][idx])


def _placed_attachments(records, classes_by_lower, skeletons_by_lower, folded_models):
    """Expand geometry hung on a placed prop's hardpoints via AttachOdf into
    placed instance records (e.g. Jabba on his bed, the rancor in its pit).
    Foliage, lights and godrays stay excluded."""
    found = []
    for rec in records:
        for kind, m in _hardpoints(rec, classes_by_lower, skeletons_by_lower):
            attached_cls = classes_by_lower[kind]
            if (attached_cls.get("base") or "").lower() in _NON_GEOM_ATTACH_BASES:
                continue
            geom = _prop(attached_cls, "GeometryName", kind)
            if not (folded_models.get(kind) or folded_models.get(str(geom).lower())):
                continue
            found.append({"name": "", "class": kind, "xfrm": _upright_xfrm(m), "props": []})
    return found


def _creature_animation(cls):
    """The animation record (extract.animated_prop_animation) of an animated prop that seizes soldiers,
    or None for any other class and for one whose settings do not read as numbers."""
    from extract import animated_prop_animation
    if ((cls or {}).get("base") or "").lower() != "animatedprop" or not _prop_list(cls, "AttachTrigger"):
        return None
    props = [(zero_swbf2.ODF_SPELLINGS.get(k.lower(), k), v) for k, v in cls["props"]]
    try:
        record = animated_prop_animation({"base": "animatedprop", "props": props})
    except ValueError:
        return None
    for grab in (record or {}).get("attach", ()):
        # The 2005 setting leaves out the soldiers' animation set, which has the clip once, with the rifle's.
        if not grab["clip"].startswith("human_"):
            grab["clip"] = "human_rifle_" + grab["clip"]
    return record if record and record.get("attach") else None


def _creature_clips(archives, cls, model, animation, skeleton, floats):
    """A creature's own clips, bound to its model's bones, from the first bank of its name in anything the
    map's missions load: often another archive than the creature's model. None without its first clip."""
    names = {crc(clip): clip for clip in animation["clips"]}
    bone_index = {crc(bone): i for i, bone in enumerate(skeleton["names"])}
    root = bone_index.get(crc("DummyRoot"))
    wanted = str(_prop(cls, "AnimationName") or model).strip().lower()
    for data in archives:
        for start, stop in iter_all_archives(data):
            for tag, b, e in chunks(data, start, stop):
                name = child(data, b, e, b"NAME") if tag == b"zaa_" else None
                if not name or cstr_at(data, *name).lower() != wanted:
                    continue
                body = child(data, b, e, b"BIN_")
                if body is None:
                    continue
                clips = {}
                try:
                    parsed, curves = zero_anim.parse_bank(data[body[0]:body[1]])
                    for name_crc, flags, frames, bones in parsed:
                        clip = names.get(name_crc)
                        if clip is None or clip in clips:
                            continue
                        # A bank can record a bone twice; the last record is the one that moves.
                        tracks = dict(zero_anim.decode_clip(bones, frames, curves, bone_index))
                        travel = [0.0, 0.0, 0.0]
                        if flags & zero_anim.ROOT_MOTION and root in tracks:
                            last = (frames - 1) * 7
                            travel = [tracks[root][last + 4 + k] - tracks[root][4 + k] for k in range(3)]
                        clips[clip] = {"frames": frames, "flags": flags, "offset": len(floats),
                                       "tracks": list(tracks), "travel": travel}
                        for samples in tracks.values():
                            floats.extend(samples)
                except (struct.error, KeyError, IndexError, ValueError):
                    # A bank that does not read leaves the creature the drawing it was.
                    return None
                if animation["clips"][0] not in clips:
                    return None
                return {"fps": zero_anim.FPS, "bones": skeleton["names"], "clips": clips}
    return None


class _Creatures:
    """The animated props of a map that seize soldiers, with their clips. The game hangs most on another
    prop's hardpoint (AttachOdf), so the world never places them itself."""

    def __init__(self, classes, skeletons, models, archives):
        self.classes, self.skeletons, self.models, self.archives = classes, skeletons, models, archives
        self.animations, self.floats = {}, array.array("f")

    def _record(self, kind):
        cls = self.classes.get(kind.lower())
        record = _creature_animation(cls)
        if not record:
            return None, None
        model = str(_prop(cls, "GeometryName", kind)).lower()
        model = model if model in self.models else kind.lower()
        if model not in self.animations:
            skeleton = self.skeletons.get(model)
            self.animations[model] = skeleton and _creature_clips(
                self.archives, cls, model, record, skeleton, self.floats)
        return (model, record) if self.animations[model] else (None, None)

    def add(self, records, placed):
        """Give the placed creatures their animation, and add the hung ones after the map's own objects."""
        for entry in placed:
            model, record = self._record(entry["class"])
            if record:
                entry.update(model=model, animation=record)
        for rec in _placed_attachments(records, self.classes, self.skeletons, self.models):
            model, record = self._record(rec["class"])
            if record:
                matrix = mat4(rec["xfrm"])
                placed.append({"name": "", "class": rec["class"], "base": "animatedprop", "matrix": matrix,
                               "position": [round(v, 4) for v in matrix[12:15]], "properties": [],
                               "model": model, "animation": record})

    def write(self, out):
        animations = {model: meta for model, meta in self.animations.items() if meta}
        path = out / "props_anims.bin"
        if animations:
            if sys.byteorder != "little":
                self.floats.byteswap()
            path.write_bytes(self.floats.tobytes())
        else:
            path.unlink(missing_ok=True)
        return {"animations": animations} if animations else {}


def _update_bounds(bounds, point):
    for axis, coord in enumerate(point):
        if not math.isfinite(coord):
            raise ValueError(f"Nonfinite world position {point}")
        bounds[0][axis] = min(bounds[0][axis], coord)
        bounds[1][axis] = max(bounds[1][axis], coord)


def _empty_bounds():
    return [[float("inf"), float("inf"), float("inf")], [float("-inf"), float("-inf"), float("-inf")]]


def _finalize_bounds(bounds, library=None):
    if not math.isfinite(bounds[0][0]):
        return library or {"min": [0.0, 0.0, 0.0], "max": [0.0, 0.0, 0.0]}
    limits = {
        "min": [math.floor(v * 1000) / 1000 for v in bounds[0]],
        "max": [math.ceil(v * 1000) / 1000 for v in bounds[1]],
    }
    if library:
        # Other missions on this world can set a wider flight volume.
        # Combine after rounding to avoid rounding the library twice.
        for edge, pick in (("min", min), ("max", max)):
            limits[edge] = [pick(a, b) for a, b in zip(limits[edge], library[edge], strict=True)]
    return limits


_AUDIO_REGION_PREFIXES = ("soundstream", "soundstatic", "soundspace")
# The widest battle the wire carries on an axis, its 64 m margins left out (bfe-presentation PositionBounds).
_BATTLE_SPAN_METRES = 65_536.0 - 2 * 64.0


def _update_region_bounds(bounds, reg):
    """Expand bounds by all 8 transformed corners of a gameplay region.

    Ambient sound reach regions (`soundstream`, `soundstatic`, `soundspace`)
    span kilometres of audio falloff rather than reachable play space and are
    excluded from wire bounds.
    """
    rname = (reg.get("name") or "").strip().lower()
    if any(rname.startswith(prefix) for prefix in _AUDIO_REGION_PREFIXES):
        return
    m = reg.get("matrix")
    size = reg.get("size")
    if not m or len(m) < 16:
        return
    if not size or len(size) < 3:
        _update_bounds(bounds, (m[12], m[13], m[14]))
        return
    rtype = (reg.get("type") or "").strip().lower()
    sx, sy, sz = abs(float(size[0])), abs(float(size[1])), abs(float(size[2]))
    if rtype == "sphere":
        extent = [math.hypot(sx, sy, sz)] * 3
    elif rtype == "cylinder":
        axes = [m[i:i + 3] for i in (0, 4, 8)]
        lengths = [math.hypot(*v) for v in axes]
        radius = math.hypot(sx * lengths[0], sz * lengths[2])
        extent = [radius * math.hypot(axes[0][i] / (lengths[0] or 1),
                                     axes[2][i] / (lengths[2] or 1)) + sy * abs(axes[1][i])
                  for i in range(3)]
    else:
        extent = [sx * abs(m[i]) + sy * abs(m[i+4]) + sz * abs(m[i+8]) for i in range(3)]
    if "death" in rname and max(extent) > 2048.0:
        return
    # A volume wider on an axis than a battle can be (a kill floor laid 90 km wide under a mod's space battle)
    # bounds the battle only along its other axes: on that axis it adds its centre.
    extent = [0.0 if 2 * e > _BATTLE_SPAN_METRES else e for e in extent]
    for sign in (-1, 1):
        _update_bounds(bounds, [m[12+i] + sign * extent[i] for i in range(3)])


def _motion_radius(clip):
    """Maximum planar distance of constant forward travel through linear yaw keys.

    Reflection of either local axis leaves this radius unchanged. On straights
    only endpoints can be farthest. On an arc also test the two radial extrema.
    """
    positions, angles = clip["positions"], clip["rotations"]
    travel = sum(math.dist(a["value"], b["value"]) for a, b in zip(positions, positions[1:]))
    if not travel:
        return 0.0, True
    planar = (clip["localTranslation"] and len(positions) == 2 and len(angles) >= 2
              and positions[0]["time"] == angles[0]["time"] == 0
              and positions[-1]["time"] == angles[-1]["time"] > 0
              and all(k["type"] == 1 and k["value"][:2] == [0, 0] for k in positions)
              and all(k["type"] == 1 and k["value"][0] == k["value"][2] == 0 for k in angles))
    if not planar:
        return travel, False
    speed = travel / positions[-1]["time"]
    x = z = radius = 0.0
    for a, b in zip(angles, angles[1:]):
        start, stop = a["value"][1], b["value"][1]
        distance = speed * (b["time"] - a["time"])
        if stop == start:
            x += distance * sin(start)
            z += distance * cos(start)
        else:
            r = distance / (stop - start)
            cx, cz = x + r * cos(start), z - r * sin(start)
            lo, hi = sorted((start, stop))
            peak = atan2(-cz, cx)
            for n in range(math.ceil((lo - peak) / math.pi), math.floor((hi - peak) / math.pi) + 1):
                angle = peak + n * math.pi
                radius = max(radius, math.hypot(cx - r * cos(angle), cz + r * sin(angle)))
            x, z = cx - r * cos(stop), cz + r * sin(stop)
        radius = max(radius, math.hypot(x, z))
    return radius, True


def _update_motion_bounds(bounds, worlds, objects, models, collisions, polys, render_only=None):
    by_name = {obj["name"].lower(): obj for obj in objects}
    radius = {}
    for model, parts in models.items():
        points = (p for part in parts for p in part["positions"])
        radius[model] = max((math.hypot(*p) for p in points), default=0)
        if model in collisions:
            info = collisions[model]
            start = info["firstTriangle"] * 3
            for i in set(polys["idx"][start:start + info["triangleCount"] * 3]):
                radius[model] = max(radius[model], math.hypot(*polys["pos"][3*i:3*i+3]))
    for motion in worlds:
        children = {h["parent"].lower(): h["children"] for h in motion["hierarchies"]}
        for group in motion["groups"].values():
            for binding in group["bindings"]:
                name = binding["object"].lower()
                obj = by_name.get(name)
                clip = motion["clips"].get(binding["clip"])
                if not obj or not clip:
                    continue
                matrix = obj["matrix"]
                center = matrix[12:15]
                body = radius.get((obj.get("model") or obj["class"]).lower(), 0)
                for member in children.get(name, ()):
                    attached = by_name.get(member.lower())
                    if attached:
                        size = radius.get((attached.get("model") or attached["class"]).lower(), 0)
                        body = max(body, math.dist(center, attached["matrix"][12:15]) + size)
                travel, planar = _motion_radius(clip)
                # A ship can warp out and back along one axis. If the sphere of
                # total travel is too wide for the wire, bound linear segments
                # by their actual endpoints in the object's base frame instead.
                if (render_only is not None and 2 * (body + travel) > _BATTLE_SPAN_METRES
                        and not clip["localTranslation"] and all(k["type"] == 1 for k in clip["positions"])):
                    for key in clip["positions"]:
                        point = transform_point(matrix, key["value"])
                        # Some clips park a hidden object 100 km away. A pose
                        # that cannot share a battle with its placement is visual only.
                        distant = any(abs(p - c) > _BATTLE_SPAN_METRES for p, c in zip(point, center))
                        for sign in (-1, 1):
                            _update_bounds(render_only if distant else bounds, [p + sign * body for p in point])
                    travel = 0.0  # Still enclose the body at its placed position.
                ext = [body + travel * (math.hypot(matrix[i], matrix[8+i]) if planar else 1) for i in range(3)]
                for sign in (-1, 1):
                    _update_bounds(bounds, [v + sign * r for v, r in zip(center, ext)])


def _update_manifest_flight_bounds(bounds, manifest):
    """Expand vertical wire bounds by SetMin/Max(Player)FlyHeight calls when a
    bfe-script-tool mission manifest is supplied."""
    if not isinstance(manifest, dict):
        return
    lo, hi = bounds[0], bounds[1]
    if not math.isfinite(lo[0]):
        return
    cx = 0.5 * (lo[0] + hi[0])
    cz = 0.5 * (lo[2] + hi[2])
    for call in manifest.get("calls") or []:
        fn = call.get("function") or call.get("name") or ""
        args = call.get("args") or []
        if not args:
            continue
        if fn == "SetWorldExtents":
            radius = abs(float(args[0]))
            for sign in (-1, 1):
                _update_bounds(bounds, (sign * radius, 0, sign * radius))
        if fn in ("SetMinFlyHeight", "SetMaxFlyHeight", "SetMinPlayerFlyHeight", "SetMaxPlayerFlyHeight"):
            try:
                y = float(args[0])
            except (TypeError, ValueError):
                continue
            _update_bounds(bounds, (cx, y, cz))


def _manifest_fish(manifests):
    """The fish of each recorded mission that has any, by script name."""
    from zero_lua import fish_types
    found = {}
    for manifest in manifests or ():
        if isinstance(manifest, dict) and manifest.get("script"):
            fish = fish_types((call.get("function") or call.get("name") or "", call.get("args") or ())
                              for call in manifest.get("calls") or ())
            if fish:
                found[manifest["script"]] = fish
    return found


def _manifest_asteroid_requests(manifests):
    """Asteroid class names requested by FillAsteroidRegion / FillAsteroidPath
    calls in recorded mission manifests, in first-seen order (case-folded)."""
    requested = []
    seen = set()
    for manifest in manifests or ():
        if not isinstance(manifest, dict):
            continue
        for call in manifest.get("calls") or ():
            fn = call.get("function") or call.get("name") or ""
            args = call.get("args") or ()
            if fn == "FillAsteroidRegion" and len(args) >= 2 and isinstance(args[1], str):
                raw = args[1]
            elif fn == "FillAsteroidPath" and len(args) >= 3 and isinstance(args[2], str):
                raw = args[2]
            else:
                continue
            key = raw.strip().lower().removesuffix(".odf")
            if key and key not in seen:
                seen.add(key)
                requested.append(key)
    return requested


def _asteroid_fill_classes(manifests, classes_by_lower):
    """Resolve script-only asteroid classes (and genuinely available ChildAsteroid
    classes) requested by FillAsteroidRegion / FillAsteroidPath within the map's
    loaded class catalog. Missing classes are skipped without guessing aliases."""
    queue = _manifest_asteroid_requests(manifests)
    seen = set()
    resolved = []
    index = 0
    while index < len(queue):
        key = queue[index]
        index += 1
        if key in seen:
            continue
        seen.add(key)
        cls = classes_by_lower.get(key)
        if not cls or (cls.get("base") or "").lower() != "asteroid":
            continue
        resolved.append(key)
        for prop_key, reference in cls.get("props", ()):
            spelled = zero_swbf2.ODF_SPELLINGS.get(prop_key.lower(), prop_key)
            if spelled != "ChildAsteroid" or not isinstance(reference, str):
                continue
            tokens = reference.split()
            if not tokens:
                continue
            child_key = tokens[0].strip().lower().removesuffix(".odf")
            if child_key and child_key not in seen:
                queue.append(child_key)
    return resolved


def _extra_worlds(map_id, manifests, read, taken=()):
    """The worlds a mod's missions of `map_id` read beside the map's own (tools/zero_addon.py mod_worlds), as
    the game loads each world a mission reads: for each, its plan key and spelling, its archive, its own part
    (the base section) and the layers the missions ask of it that it holds, as [(key, section)] and
    {asked name: key}. A layer's key is its name, or the world's key and its name where `taken` (the map's
    own layer keys) or another world has that name. A layer a mission asks of a world that does not hold it
    loads nothing, as in the game."""
    planned = zero_addon.mod_world(map_id)
    if not planned or len(planned["worlds"]) < 2:
        return []
    from zero_mission2 import world_reads
    taken = set(taken)
    out = []
    for world in planned["worlds"][1:]:
        asked = []
        for manifest in manifests:
            for spelling, names in world_reads(manifest, planned.get("addOn")):
                if spelling == world["read"]:
                    asked.extend(n for n in names if n not in asked)
        path = Path(world["path"])
        data = read(path)
        ws = zero_swbf2.world_sections(data, path.stem.lower(), asked, keep_unnamed=True)
        if ws["base"] is None:
            raise ValueError(f"{path}: not a valid ucfb map archive")
        taken.add(world["key"])
        layers, keys = [], {}
        for name in asked:
            sec = ws["layers"].get(f"{fnv1a(name):08x}")
            if sec is None or sec["name"] != name:
                print(f"  {map_id}: {world['read']} holds no layer {name}; its own part loads alone", flush=True)
                continue
            key = name if name not in taken else f"{world['key']}.{name}"
            taken.add(key)
            layers.append((key, sec))
            keys[name] = key
        out.append({"key": world["key"], "read": world["read"], "data": data, "base": ws["base"],
                    "layers": layers, "keys": keys})
    return out


def _mission_layers(manifest, map_id, extra_worlds):
    """The layer keys a mission's record activates: those of the map's own world it asks for, then for each
    other world it reads, that world's own part and the layers it asks of it that the world holds."""
    from zero_mission2 import world_reads
    layers = list(mission_assets(manifest, map_id)["layers"])
    reads = dict(world_reads(manifest, (zero_addon.mod_world(map_id) or {}).get("addOn")))
    for world in extra_worlds:
        if world["read"] in reads:
            layers.append(world["key"])
            layers.extend(world["keys"][n] for n in reads[world["read"]] if n in world["keys"])
    return layers


def _load_sky_subarchive(map_id, sky_sub=None):
    """For space maps (spa*), read the planet's sub-archive inside spa/spa_sky.lvl (in a mod's run, the sky
    archive its missions read, tools/zero_addon.py mod_worlds)."""
    if not sky_sub:
        return None, None, None
    planned = (zero_addon.mod_world(map_id) or {}).get("sky")
    sky_path = (Path(planned["path"]) if planned else
                resolve(GAME, zero_family.profile("swbf2").planet_folder(map_id), "spa_sky.lvl"))
    sky_bytes = sky_path.read_bytes()
    # Sky packages use the planet archive directory ids. Some never appear
    # as requests in a stock setup trace, but their folders still exist.
    planet_names = [p.name for p in GAME.iterdir() if p.is_dir()]
    sections = zero_swbf2.world_sections(sky_bytes, sky_path.stem, [sky_sub, *planet_names], keep_unnamed=True)
    selected, = zero_swbf2.requested_layers(sections["layers"], [sky_sub], sky_path.stem)
    source = planned["read"] if planned else sky_path.relative_to(GAME).as_posix()
    return sky_bytes, selected["range"], f"{source};{selected['name']}"


def _sky_sections(data, base_range, sky_bytes, sky_range):
    """A map's sky config with its SkyInfo and DomeInfo. A planet's sub-archive supplies the domes of a map
    whose own DomeInfo has no DomeModel."""
    from extract import dome_models

    sky_config = next((parse_config(data, b, e) for t, b, e in chunks(data, *base_range) if t == b"sky_"), [])
    sky_info = section(sky_config, "SkyInfo")
    dome_info = section(sky_config, "DomeInfo")
    if sky_bytes and sky_range and not dome_models(dome_info):
        for t, b, e in chunks(sky_bytes, *sky_range):
            if t == b"sky_":
                ext_sky = parse_config(sky_bytes, b, e)
                sky_config = sky_config + ext_sky
                dome_info = dome_info + section(ext_sky, "DomeInfo")
                sky_info = sky_info or section(ext_sky, "SkyInfo")
                break
    return sky_config, sky_info, dome_info


def _lighting_from_swbf2(sky_info, lights_list, global_lights):
    """Build the map.json `lighting` block from SkyInfo + 2005 lght chunks."""
    by_lower = {l["name"].lower(): l for l in lights_list if l.get("name")}
    l1_name = (global_lights.get("light1") or "").lower()
    l2_name = (global_lights.get("light2") or "").lower()
    sun = by_lower.get(l1_name) or next((l for l in lights_list if l.get("type") == "directional"), None)
    back = by_lower.get(l2_name) if l2_name else None

    # Prepared lighting uses 0..255 RGB. Individual lght records use 0..1.
    def rgb(light, default):
        return [round(v * 255, 4) for v in light[:3]] if light else default

    ambient = value(sky_info, "AmbientColor") or rgb(global_lights.get("top"), [128, 128, 128])
    fog_range = value(sky_info, "FogRange") or []
    return {
        "ambient": ambient,
        "top": value(sky_info, "TopDirectionalAmbientColor") or rgb(global_lights.get("top"), ambient),
        "bottom": value(sky_info, "BottomDirectionalAmbientColor") or rgb(global_lights.get("bottom"), ambient),
        "character": value(sky_info, "CharacterAmbientColor") or ambient,
        "sunDirection": sun.get("direction") if sun else [0, -1, 0],
        "sunColor": rgb(sun.get("color") if sun else None, [255, 255, 255]),
        "backDirection": back.get("direction") if back else None,
        "backColor": rgb(back.get("color"), None) if back else None,
        "fogColor": value(sky_info, "FogColor") or [0, 0, 0],
        "fogNear": float(fog_range[0]) if len(fog_range) >= 1 else 0.0,
        "fogFar": float(fog_range[1]) if len(fog_range) >= 2 else 0.0,
    }


def _parent_archives():
    return [read_archive(Path(p)) for p in os.environ.get("BFE_MOD_PARENTS", "").split(os.pathsep) if p.strip()]


def _model_image_slots(part):
    return ((part, "texture"), (part, "bump"), (part["material"], "detail"))


def _model_image_alias(image, shared, library_aliases):
    # An add-on can load a different number of images than the base game.
    # Reuse the stock name only for identical pixels. Never let another
    # image take the stock name just because it has the same ordinal.
    if library_aliases:
        from zero_texture import png_bytes
        digest = hashlib.sha256(png_bytes(*image)).hexdigest()
        for alias, original in library_aliases.items():
            if original != digest:
                continue
            claimed = shared.get(alias)
            if claimed is None or image.same_source(claimed) or hashlib.sha256(png_bytes(*claimed)).hexdigest() == digest:
                return alias
    index = len(shared)
    while f"bfe_model_image_{index}" in shared or f"bfe_model_image_{index}" in library_aliases:
        index += 1
    return f"bfe_model_image_{index}"


def _scope_model_images(textures, local_models, library_aliases=()):
    """A map and a side can both supply ANIMATED1 with different frames.
    Keep the first spelling for shared references. Only alias a model's own
    2D picture when flattening these archives would replace its pixels."""
    shared = {name.lower(): image for name, image in textures.items()}
    for models, local in local_models:
        resolved = {}
        for parts in models:
            for part in parts:
                for record, slot in _model_image_slots(part):
                    name = record.get(slot)
                    if not name:
                        continue
                    key = name.lower()
                    if key not in local:
                        key = key.removesuffix(".tga")
                    if key not in local:
                        continue
                    if key not in resolved:
                        image = local[key]
                        alias = None
                        if not image.same_source(shared[key]):
                            alias = _model_image_alias(image, shared, library_aliases)
                            if alias not in shared:
                                textures[alias] = shared[alias] = image
                        resolved[key] = alias
                    if resolved[key]:
                        record[slot] = resolved[key]


def _collect_section_resources(archives_with_sections, *, parents=(), cubes=None, library_aliases=()):
    """Collect models, far_models, skeletons, textures, coll, prim, classes across
    a list of (bytes, sections_list) pairs (first definition wins)."""
    models, far_models, skeletons, textures = {}, {}, {}, {}
    c_meshes, p_shapes = {}, {}
    sources = list(archives_with_sections)
    local_models = []
    shared = set()
    for data, sections in sources:
        near, far, images = {}, {}, {}
        collect_models(data, near, skeletons, far=far, sections=sections, swbf2=True)
        collect_textures(data, images, sections=sections, decodable=SWBF2_DECODABLE, cubes=cubes)
        new = []
        for target, source in ((models, near), (far_models, far)):
            for name, parts in source.items():
                if name not in target:
                    target[name] = parts
                    new.append(parts)
        local = {}
        for name, image in images.items():
            key = name.lower()
            local.setdefault(key, image)
            if key not in shared:
                shared.add(key)
                textures[name] = image
        if new:
            local_models.append((new, local))
        for k, v in coll_meshes(data, sections=sections, with_masks=True).items():
            c_meshes.setdefault(k.lower(), v)
        for k, v in prim_shapes(data, sections=sections).items():
            p_shapes.setdefault(k.lower(), v)
    _scope_model_images(textures, local_models, library_aliases)
    # No selected sections: class_catalog may follow an ancestor into a
    # parent archive, but its other classes and geometry are not loaded.
    sources.extend((data, ()) for data in parents)
    classes = zero_swbf2.class_catalog(sources, CLASSES)
    return models, far_models, skeletons, textures, c_meshes, p_shapes, classes


# In the November Geonosis DXT1 overview, bright orange sand crosses the
# 8-bit red limit and wraps back to zero. Match the decoded pixels, since
# stock Geonosis and the siege map both use the same texture name.
_WRAPPED_GEO1 = "f1bfe3b6401eef4827872646da8d57206f6b2b4e2a63f40031f2c21223e86f15"


def _repair_terrain_overview(textures, name):
    if name.lower() != "geo1":
        return
    for key, image in textures.items():
        if key.lower() != "geo1":
            continue
        width, height, rgba = image
        if (width, height) != (256, 256) or hashlib.sha256(rgba).hexdigest() != _WRAPPED_GEO1:
            continue
        # Saturate only the wrapped red samples before generating the mip
        # chain. Other uses of the source image retain their original bytes.
        fixed = bytearray(rgba)
        for i in range(0, len(fixed), 4):
            if fixed[i] < fixed[i + 1]:
                fixed[i] = 255
        textures[key] = (width, height, fixed)


def _write_textures_once(write_textures, textures, names, out_dir):
    """write_textures with names that differ only in case written once, under their first spelling in
    sorted order: the game reads them as one texture, and a disk that ignores case holds one file.
    Every spelling maps to that file."""
    spelling = {}
    for name in sorted(names):
        spelling.setdefault(name.lower(), name)
    paths = write_textures(textures, set(spelling.values()), out_dir)
    return {name: paths[spelling[name.lower()]] for name in sorted(names) if spelling[name.lower()] in paths}


# A mod's surface whose texture no archive its missions read holds is drawn untextured by the
# game. The renderer's surface shaders are those the game's own maps need, which always have a
# texture for most kinds of surface, so in a mod's run (tools/zero_mod2.py) such a surface gets
# this plain white texture instead: white under the surface's colour is what untextured draws.
UNTEXTURED = "bfe_untextured"


def _soldier_root_named(skeleton, parts):
    """A soldier model whose skeleton has no DummyRoot: an older export roots it at another dummy
    (Tatooine: Dust2's clone commander at GroundDummy) in the place the game's soldier skeletons
    keep DummyRoot. In a mod's run that single root is named DummyRoot, its children and any rigid
    part hung from it following, so the soldier is built and animated as the game's own are.
    Returns the skeleton and parts unchanged otherwise."""
    names = skeleton["names"]
    if any(name.lower() == "dummyroot" for name in names):
        return skeleton, parts
    roots = [name for name, parent in zip(names, skeleton["parents"]) if not parent or parent == name]
    if len(roots) != 1:
        return skeleton, parts
    old = roots[0]

    def rename(name):
        return "DummyRoot" if name == old else name

    named = {**skeleton, "names": [rename(n) for n in names],
             "parents": [rename(p) if p else p for p in skeleton["parents"]]}
    return named, [{**part, "bone": "DummyRoot"} if part.get("bone") == old else part for part in parts]


def _fix_material_textures(model_sets, textures):
    """Resolve image extensions against archive names and retain broken source references."""
    available = {name.lower(): name for name in textures}
    missing = set()
    stand_in = zero_addon.is_mod_run()
    for models in model_sets:
        for parts in models.values():
            for part in parts:
                material = part["material"]
                for owner, field in _model_image_slots(part):
                    name = owner.get(field)
                    if not name or name.lower() in available:
                        continue
                    stem, ext = os.path.splitext(name)
                    match = available.get(stem.lower()) if ext.lower() == ".tga" else None
                    if match:
                        owner[field] = match
                    elif field == "texture" and name.lower() == "noicon":
                        # Retail uses this unmapped TNAM on deliberately bare
                        # parts. A supplied texture of that name wins above.
                        part["material"]["sourceTexture"] = name
                        part[field] = ""
                    else:
                        material["missing" + field.title()] = name
                        owner[field] = "" if field == "texture" else None
                        missing.add(name)
                material["textureMode"] = ("image" if part["texture"] else
                                           "missing" if "missingTexture" in material else "none")
                if stand_in and material["textureMode"] == "missing":
                    textures.setdefault(UNTEXTURED, (4, 4, bytes([255]) * 64))
                    part["texture"] = UNTEXTURED
    return missing


def _keep_library_bare_surfaces(records, library_parts):
    """A mod's white fallback alone must not replace the shared world's mesh pack.
    Match the entire prepared part, including the original missing image, draw
    state and buffer ranges, so a same-named mod surface keeps its own material."""
    for model, index, stock in library_parts:
        parts = records.get(model, ())
        if index < len(parts):
            part = parts[index]
            if part["texture"] == UNTEXTURED and {**part, "texture": ""} == stock:
                part["texture"] = ""


def _material_bucket(buckets, part, dynamic, far=False, *, vertex_limit=None):
    from extract import Bucket, material_key
    key = material_key(part, dynamic)
    material = part["material"]
    full_key = (key, json.dumps(material, sort_keys=True))
    if vertex_limit and full_key in buckets and buckets[full_key].count + len(part["positions"]) > vertex_limit:
        # Keep this complete batch in draw order and open a new one.
        buckets[(full_key, len(buckets))] = buckets.pop(full_key)
    if full_key not in buckets:
        bucket = Bucket(key)
        bucket.extra = {"material": material}
        if far:
            bucket.extra["far"] = True
        buckets[full_key] = bucket
    return buckets[full_key]


def _write_prop_attributes(models, records, skeletons, out):
    """Attach rest-pose vertex streams to the existing model-space mesh records."""
    rigs = {}
    filename = "props_attributes.bin"
    with (out / filename).open("wb") as buffer:
        def stream(offsets, name, typecode, values):
            offsets[name] = buffer.tell()
            packed = array.array(typecode, values)
            if sys.byteorder != "little":
                packed.byteswap()
            buffer.write(packed)

        for name, parts in records.items():
            skeleton = skeletons.get(name)
            bone_indices = {}
            if skeleton:
                rigs[name] = bind_bones(skeleton)
                bone_indices = {bone["name"]: i for i, bone in enumerate(rigs[name])}
            for rec, part in zip(parts, models[name], strict=True):
                rec["bindBone"] = bone_indices.get(part.get("bone"), -1)
                offsets = rec["vertexStreams"] = {}
                for source, target in (("colors", part.get("colorKind")), ("tints", "tint"),
                                       ("tangents", "tangent"), ("binormals", "binormal")):
                    if part.get(source):
                        stream(offsets, target, "f", (x for vertex in part[source] for x in vertex))
                if part.get("skinJoints"):
                    rec["influencesPerVertex"] = 3
                    stream(offsets, "joints", "I", part["skinJoints"])
                    stream(offsets, "weights", "f", part["skinWeights"])
                elif part.get("joints"):
                    rec["influencesPerVertex"] = 1
                    stream(offsets, "joints", "I", part["joints"])
    return {"skeletons": rigs, "attributesFile": filename}


# Collision mask bits (docs/formats.md): soldier 1, vehicle 2, building 4,
# terrain 8, ordnance 16, flyer 32; 0 admits all six.
MASK_ALL_BITS, MASK_VEHICLE, MASK_FLYER = 0x3F, 0x02, 0x20


def collision_cleared(cls):
    """The mask bits an object's class takes from collision pieces it does
    not name: the game gives vehicles none of it for `VehicleCollision` CLEAR
    or NONE, and with `UseVCollForFlyers` 1 flyers use that vehicle collision
    too (a hangar's shield, which craft fly through and soldiers do not)."""
    return collision_rules(cls, ())("")


# A class lists, per kind of thing, the collision pieces that thing meets:
# its collision mesh (named CollisionMesh) and its primitives by name.
COLLISION_KEYS = {"soldiercollision": 0x01, "vehiclecollision": 0x02, "buildingcollision": 0x04,
                  "terraincollision": 0x08, "ordnancecollision": 0x10}


def collision_pieces(model, meshes, shapes):
    """The names a class's collision lists use for a model's pieces."""
    names = ["collisionmesh"] if meshes.get(model) else []
    return names + [str(shape.get("name") or "").lower() for shape in shapes.get(model, [])]


def collision_rules(cls, pieces):
    """For each collision piece (by name), the mask bits its object's class
    takes away. As the game reads a class: a kind of thing that the class
    names pieces for (`SoldierCollision`, `VehicleCollision`,
    `BuildingCollision`, `TerrainCollision`, `OrdnanceCollision`) meets only
    the named pieces, NONE or CLEAR leaves it none, and a kind the class does
    not name meets every piece. `VehicleCollisionOnly` names a piece for
    vehicles and takes it from soldiers and ordnance. A name that is not one
    of the model's pieces is ignored. With `UseVCollForFlyers` 1 flyers meet
    what vehicles meet."""
    known = set(pieces)
    sets = {}
    flyers = False
    for key, value in (cls or {}).get("props", ()):
        key = key.lower()
        value = str(value).strip().lower()
        if key in COLLISION_KEYS:
            bit = COLLISION_KEYS[key]
            if value in ("none", "clear"):
                sets[bit] = set()
            elif value in known:
                sets.setdefault(bit, set()).add(value)
        elif key == "vehiclecollisiononly" and value in known:
            sets.setdefault(MASK_VEHICLE, set()).add(value)
            for bit in (COLLISION_KEYS["soldiercollision"], COLLISION_KEYS["ordnancecollision"]):
                sets[bit] = (sets[bit] if bit in sets else set(known)) - {value}
        elif key == "usevcollforflyers":
            flyers = value == "1"

    def cleared(name):
        bits = 0
        for bit, named in sets.items():
            if name not in named:
                bits |= bit
        if flyers and bits & MASK_VEHICLE:
            bits |= MASK_FLYER
        return bits
    return cleared


def cylinder_segments(kind, size):
    """Side count for a 2005 cylinder primitive so inscribed chords stay within
    3 cm of the authored radius (a 90 m platform cylinder with 16 sides cuts
    1.73 m off its rim and opens a void gap at bridge seams)."""
    if kind != CYLINDER or not size or size[0] <= 0.03:
        return 16
    r = float(size[0])
    c = max(-1.0, 1.0 - 0.03 / r)
    n = math.ceil(math.pi / atan2(math.sqrt(max(0.0, 1.0 - c * c)), c))
    return max(16, min(128, n))


def _asteroid_faces(cls, parts):
    """Use the visible triangles of damageable rocks without a collision asset.

    Some asteroid models have neither coll nor prim. Keep their real silhouette
    as a shared, model-space surface. Never replace an authored collision mesh
    (including an explicitly empty one) or make a decorative rock solid.
    """
    if (cls or {}).get("base") != "asteroid":
        return []
    try:
        if not (float(_prop(cls, "MaxHealth", 0)) > 0 and float(_prop(cls, "Collidable", 1)) > 0):
            return []
    except (TypeError, ValueError):
        return []
    return [(part["positions"], zip(*[iter(part["indices"])] * 3, strict=True), 0)
            for part in parts if part["indices"]]


def _place_collision(model, matrix, meshes, shapes, skeleton, polys, cls=None):
    # Keep the archive mask per triangle for soldier, flyer and vehicle queries,
    # less the bits the object's class takes from that piece.
    masks = polys.setdefault("masks", bytearray())
    cleared = collision_rules(cls, collision_pieces(model, meshes, shapes))

    def own(mask, name):
        bits = cleared(name)
        if not bits:
            return mask
        # An authored zero is a wildcard. A piece with no categories left
        # must never reach the collision stream as another wildcard.
        return ((mask or MASK_ALL_BITS) & ~bits & 0xFF) or None

    for positions, faces, mask in meshes.get(model, []):
        mask = own(mask, "collisionmesh")
        if mask is None:
            continue
        place_mesh(positions, faces, matrix, polys)
        masks.extend(bytes([mask]) * (len(polys["poly"]) - len(masks)))
    for shape in shapes.get(model, []):
        mask = own(shape.get("mask", 0), str(shape.get("name") or "").lower())
        if mask is None:
            continue
        local = shape["matrix"]
        parent = shape.get("parent")
        if skeleton and parent in skeleton["names"]:
            local = mul(skeleton["model"][skeleton["names"].index(parent)], local)
        segs = cylinder_segments(shape["kind"], shape["size"])
        place_shape(shape["kind"], shape["size"], mul(matrix, local), polys, segments=segs)
        masks.extend(bytes([mask]) * (len(polys["poly"]) - len(masks)))


def _space_script_props(chains, inherited=()):
    """Space scripts control signs and linked shields that have the ordinary prop base.
    Keep only names from the recorded chain. A separate mission in the same archive
    must not change the world's geometry or collision membership."""
    names = set(inherited)
    seen = set()
    for _, chain in chains:
        for file, body in chain.bodies.items():
            if file in seen:
                continue
            seen.add(file)
            ids = set(identifier_constants(body))
            if "linkedshields" in ids or {"setproperty", "isvisible"} <= ids:
                names.update(ids)
    return names


def _mark_script_props(records, classes, names):
    for rec in records:
        if rec["name"].lower() in names and classes.get(rec["class"].lower(), {}).get("base") == "prop":
            rec["scriptProp"] = True


def _build_geometry_and_collision(
    records,
    classes_by_lower,
    folded_models,
    folded_far_models,
    skeletons_by_lower,
    c_meshes,
    p_shapes,
    bounds,
    animated_names,
    border_props=(),
):
    """Bucket static geometry and build world-space collision for a list of
    instance records. Returns (buckets, far_buckets, polys, stats, missing)."""
    from extract import new_polys

    buckets = {}
    far_buckets = {}
    polys = new_polys()
    missing = {}
    placed_visual = 0
    placed_coll = 0

    def add_collision(key, geom, matrix, cls):
        model = geom if geom in c_meshes or geom in p_shapes else key
        if model not in c_meshes and model not in p_shapes:
            return 0
        before = len(polys["idx"])
        _place_collision(model, matrix, c_meshes, p_shapes, skeletons_by_lower.get(model), polys, cls)
        return int(len(polys["idx"]) > before)

    for rec in records:
        cls = classes_by_lower.get(rec["class"].lower())
        base = ((cls or {}).get("base") or "").lower()
        if base in MODELLESS_BASES:
            _update_bounds(bounds, rec["xfrm"][9:12])
            continue
        is_live = base in LIVE_OR_SPECIAL_BASES or rec["name"].lower() in animated_names or rec.get("scriptProp")
        geom = _prop(cls, "GeometryName", rec["class"])
        matrix = mat4(rec["xfrm"])
        _update_bounds(bounds, rec["xfrm"][9:12])

        # Visuals: static geometry always baked; live objects still expand world bounds
        # so capital ships/frigates/shields are enclosed in map.json["bounds"].
        parts = folded_models.get(geom.lower()) or folded_models.get(rec["class"].lower())
        if parts and is_live:
            for part in parts:
                for p in part["positions"]:
                    _update_bounds(bounds, transform_point(matrix, p))
        if not is_live:
            if parts:
                dyn = (_prop(cls, "Lighting", "") or "").lower() == "dynamic"
                for part in parts:
                    _material_bucket(buckets, part, dyn).add(part, matrix)
                    for p in part["positions"]:
                        _update_bounds(bounds, transform_point(matrix, p))
                placed_visual += 1
            elif base not in ("grasspatch", "leafpatch"):
                missing[rec["class"]] = missing.get(rec["class"], 0) + 1
            for part in folded_far_models.get(geom.lower()) or folded_far_models.get(rec["class"].lower()) or []:
                _material_bucket(far_buckets, part, False, far=True).add(part, matrix)
                for p in part["positions"]:
                    _update_bounds(bounds, transform_point(matrix, p))

        # Collision: static geometry goes into world collision; live objects keep their
        # own collision ranges / models so destructible systems and shields can toggle.
        if not is_live:
            placed_coll += add_collision(rec["class"].lower(), geom.lower(), matrix, cls)

    # TreeLine placements are fixed by their path. Use the very same transforms
    # as the baked scenery, without including randomly painted foliage.
    for key, raw in border_props:
        cls = classes_by_lower.get(key)
        placed_coll += add_collision(key, _prop(cls, "GeometryName", key).lower(), mat4(raw), cls)

    for point in struct.iter_unpack("<3f", polys["pos"]):
        _update_bounds(bounds, point)
    return buckets, far_buckets, polys, {"visual": placed_visual, "collision": placed_coll}, missing


def _instances(records):
    return [{"class": r["class"], "name": r["name"], "matrix": mat4(r["xfrm"]),
             "properties": r["props"]} for r in records]


# A command post's bleed value for each side a team's name selects, in the game's order: neutral, alliance,
# empire, republic, cis, any other name (locals), heroes, villains. A post class starts every army side at 10
# and the others at 0; `ValueBleed_<Side>` sets one side and `ValueBleed` every side, the class's first, then
# the placed post's own.
BLEED_SIDES = ("Neutral", "Alliance", "Empire", "Republic", "Cis", "Locals")
BLEED_DEFAULT = (0, 10, 10, 10, 10, 0, 10, 10)


def _post_bleed(class_props, instance_props):
    slots = {}
    for name, slot in [("ValueBleed", None), *((f"ValueBleed_{side}", i) for i, side in enumerate(BLEED_SIDES))]:
        slots[name.lower()] = slot
        slots[f"{fnv1a(name):08x}"] = slot
    bleed = list(BLEED_DEFAULT)
    for key, value in [*class_props, *instance_props]:
        if key.lower() not in slots:
            continue
        number = re.match(r"\s*([+-]?\d+)", str(value))
        if number is None:
            continue
        slot = slots[key.lower()]
        if slot is None:
            bleed = [int(number[1])] * len(bleed)
        else:
            bleed[slot] = int(number[1])
    return bleed


def _defined_placed(records, classes_by_lower):
    """The placed records whose class a loaded package defines, and the names
    of the rest. A world object exists by its class: with no definition in
    anything the battle loads the original makes nothing there, however its
    model is spelled, so an undefined placement is neither drawn nor solid."""
    kept, dropped = [], set()
    for rec in records:
        if rec["class"].lower() in classes_by_lower:
            kept.append(rec)
        else:
            dropped.add(rec["class"].lower())
    return kept, dropped


def _summarize_placed_objects(records, classes_by_lower, locl, world_regions, animated_names):
    """Export every live/special placed instance (command posts, turrets,
    destructible systems, shields, vehicle spawns, flags, lights, doors,
    terminals) with its transform and instance properties."""
    by_region = {r["name"].lower(): r for r in world_regions}
    posts = []
    placed = []
    for rec in records:
        cls = classes_by_lower.get(rec["class"].lower())
        base = ((cls or {}).get("base") or "").lower()
        if base not in LIVE_OR_SPECIAL_BASES and rec["name"].lower() not in animated_names and not rec.get("scriptProp"):
            continue
        props = _prop_dict(rec)
        matrix = mat4(rec["xfrm"])
        entry = {
            "name": rec["name"],
            "class": rec["class"],
            "base": base,
            "matrix": matrix,
            "position": [round(float(v), 4) for v in rec["xfrm"][9:12]],
            "properties": [[k, v] for k, v in rec["props"]],
        }
        if rec.get("scriptProp"):
            entry["scriptProp"] = True
        geom = _prop(cls, "GeometryName")
        if geom:
            entry["model"] = geom.lower()
        placed.append(entry)
        if base == "commandpost":
            cap = by_region.get((props.get("CaptureRegion") or "").lower())
            posts.append({
                "name": rec["name"],
                "class": rec["class"],
                "label": localize(locl, props.get("HUDIndexDisplay", "")) or rec["name"],
                "team": int(float(props.get("Team", 0))) if props.get("Team") else 0,
                "position": [round(float(v), 4) for v in rec["xfrm"][9:12]],
                "matrix": matrix,
                "spawnPath": props.get("SpawnPath"),
                "captureRegion": cap["name"] if cap else props.get("CaptureRegion"),
                "controlRegion": props.get("ControlRegion"),
                "killRegion": props.get("KillRegion"),
                "allyPath": props.get("AllyPath"),
                "allyCount": int(float(props.get("AllyCount", 0))) if props.get("AllyCount") else 0,
                "valueBleed": int(float(props.get("ValueBleed", 100))) if props.get("ValueBleed") else 100,
                "bleed": _post_bleed((cls or {}).get("props") or (), rec["props"]),
                "properties": [[k, v] for k, v in rec["props"]],
            })
    return posts, placed


def planning(data, root_b, root_e):
    """The planning graph a world archive leaves loaded and the span of the arc groups applied to it. The game
    loads the chunks in order: each plan replaces the graph before it and a plnp applies its groups to the
    graph loaded then, so the last plan holds, with the groups after it."""
    plan_data, supplement = None, None
    for t, b, e in chunks(data, root_b, root_e):
        if t == b"plan":
            plan_data, supplement = zero_swbf2.parse_plan_v2(data, b, e), None
        elif t == b"plnp" and plan_data is not None:
            supplement = (b, e)
    return plan_data, supplement


def _write_planning(out, data, section, bounds, filename="planning.bin"):
    """Keep the graph and its dynamic arc groups together, including on named layers."""
    plan, supplement = planning(data, *section["range"])
    if plan is None:
        return {}
    for hub in plan["hubs"]:
        x, y, z = hub["position"]
        radius = abs(hub["radius"])
        _update_bounds(bounds, (x - radius, y, z - radius))
        _update_bounds(bounds, (x + radius, y, z + radius))
    record = {"plan": plan}
    if supplement:
        groups, packed = zero_swbf2.parse_plnp(data, *supplement)
        groups["data"] = filename
        record["planningGroups"] = groups
        (out / filename).parent.mkdir(parents=True, exist_ok=True)
        (out / filename).write_bytes(packed)
    return record


def _planning_order(manifest, map_id, extra_worlds):
    """Geometry composes the primary world first. Navigation follows the mission's
    actual reads instead, including any secondary world read before the primary."""
    if not extra_worlds:
        return {}
    from zero_mission2 import world_reads
    planned = zero_addon.mod_world(map_id)
    primary = planned["worlds"][0]["read"]
    extras = {w["read"]: w for w in extra_worlds}
    order = []
    for call in manifest["calls"]:
        for spelling, names in world_reads({"calls": [call]}, planned.get("addOn")):
            if spelling == primary:
                order.append(None)  # The map root.
                order.extend(names)
            elif spelling in extras:
                world = extras[spelling]
                order.append(world["key"])
                order.extend(world["keys"][n] for n in names if n in world["keys"])
    return {"planningOrder": list(dict.fromkeys(order))}


def _mod_capture_regions(name, posts, regions, layers):
    """Some add-ons name a capture region their map never places: a post like that cannot be captured.
    Keep every region the map or a mission layer does place. The raw instance properties keep the
    source names."""
    base = {r["name"].lower(): r["name"] for r in regions}
    known = set(base) | {r["name"].lower() for layer in layers for r in layer["regions"]}

    def resolve(rows, available):
        for post in rows:
            raw = post.get("captureRegion")
            if not raw or raw.lower() in known:
                continue
            key = raw.lower()
            # An abbreviated suffix on a post whose region spells out "capture".
            post["captureRegion"] = available.get(key + "e") if key.endswith("captur") else None
            target = post["captureRegion"] or "no capture"
            print(f"  {name}: command post {post['name']} capture region {raw} -> {target}", flush=True)

    resolve(posts, base)
    for layer in layers:
        resolve(layer["commandPosts"], {**base, **{r["name"].lower(): r["name"] for r in layer["regions"]}})


def _omit_unresolved_duplicate_bindings(name, motions):
    """Some add-ons bind an object twice in one group, once to a clip the map never defines.
    Keep every playable binding, including clips other layers supply. A missing clip with no
    working binding on that object in the group still fails mission validation."""
    clips = {clip.lower() for motion in motions for clip in motion["clips"]}
    base = {clip.lower() for clip in motions[0]["clips"]}
    for motion in motions:
        available = base | {clip.lower() for clip in motion["clips"]}
        for group, row in motion["groups"].items():
            bound = {b["object"].lower() for b in row["bindings"] if b["clip"].lower() in available}
            kept = []
            for binding in row["bindings"]:
                clip, obj = binding["clip"], binding["object"]
                if clip and clip.lower() not in clips and obj.lower() in bound:
                    print(f"  {name}: animation group {group} already binds {obj}, omitting missing clip {clip}",
                          flush=True)
                else:
                    kept.append(binding)
            row["bindings"] = kept


def _foliage_cards(records, classes, skeletons, textures, painted):
    """Placed patches use the world transform. Leaf crowns keep the entire
    hardpoint basis, including tilt, unlike upright attached set pieces."""
    from extract import FOLIAGE, FOLIAGE_BASES, foliage_class

    available = {key.lower(): key for key in textures}
    spellings = {key.lower(): key for key in FOLIAGE}
    definitions = {}
    for key, cls in classes.items():
        if (cls.get("base") or "").lower() not in FOLIAGE_BASES:
            continue
        texture = _prop(cls, "Texture", "").strip().lower()
        image = available.get(texture) or available.get(texture.removesuffix(".tga"))
        if not image:
            continue
        props = [(spellings[k.lower()], v) for k, v in cls["props"] if k.lower() in spellings]
        definition = foliage_class({"base": cls["base"], "props": props})
        definitions[key] = {**definition, "Texture": image}
    instances = [row for row in painted if row["class"] in definitions]
    for layer, rec in records:
        key = rec["class"].lower()
        scope = {"layer": layer} if layer is not None else {}
        if key in definitions:
            instances.append({"class": key, "matrix": mat4(rec["xfrm"]), **scope})
        for kind, matrix in _hardpoints(rec, classes, skeletons):
            if kind in definitions:
                instances.append({"class": kind, "matrix": matrix, **scope})
    used = {row["class"] for row in instances}
    return {"classes": {k: v for k, v in definitions.items() if k in used}, "instances": instances}


def _painted_scenery(data, terrain, classes, models):
    """Sample the painted 16 m cells for presentation. The 2005 profile
    has no verified placement table. Use a stable per-cell drawing seed,
    retain collision requests and keep these positions out of simulation."""
    from random import Random
    from zero_foliage import foliage_layers, foliage_tint, ground_frame
    from zero_terrain import height_lookup

    paint = terrain and terrain.get("foliage")
    if not paint or not paint["cells"]:
        return [], [], {}
    layers = foliage_layers(data, classes, models)
    if not layers:
        return [], [], {}
    height = height_lookup(terrain)
    extent = terrain["grid"]["size"] * terrain["grid"]["unit"] / 2
    ox, oz = paint["origin"]
    size = paint["cell"]
    cards, props = [], []
    # The native patch buffer is finite. Reject a tiny SpreadFactor before
    # it can expand a single painted cell into an unbounded placement list.
    remaining = 1_048_576
    resolved = [(i, spec) for i, spec in layers.items()
                if any(m["name"] and m["frequency"] for m in spec["meshes"])]
    for i, j, bits in paint["cells"]:
        left, top = ox + i * size, oz - j * size
        if left >= extent or left + size <= -extent or top <= -extent or top - size >= extent:
            continue
        for layer, spec in resolved:
            if not bits & (1 << layer) or i % spec["spacing"] or j % spec["spacing"]:
                continue
            remaining -= spec["count"]
            if remaining < 0:
                raise ValueError("foliage patch capacity")
            rand = Random((j * paint["side"] + i) * 4 + layer).random
            for _ in range(spec["count"]):
                pick = rand()
                mesh = next((m for m in spec["meshes"] if pick < m["cumulative"]), None)
                x, z = left + rand() * size, top - rand() * size
                yaw = rand() * math.tau
                if not mesh or not mesh["name"] or not (-extent <= x < extent and -extent <= z < extent):
                    continue
                model = mesh["kind"] == "File"
                raw = ground_frame(height, x, z, mesh["stiffness"], model, yaw, mesh["scale"])
                if raw is None:
                    continue
                if model:
                    props.append((mesh["name"], raw))
                else:
                    cards.append({"class": mesh["name"], "matrix": mat4(raw), "terrain": True,
                                  "distance": mesh["distance"], "tint": foliage_tint(terrain, x, z, mesh["variation"])})
    return cards, props, layers


def _bake_scenery(placements, classes, models, far_models, buckets, far_buckets, *, vertex_limit=1_048_576):
    """Render tree lines and painted props using the world's baked material path."""
    # Dense painted models can contribute millions of vertices to one
    # material. Bound each draw (56 MiB at WGPU's 56-byte stride), and
    # reject expansion beyond the native reader's per-file limit early.
    vertex_bytes = index_bytes = 0
    for group in (buckets, far_buckets):
        for bucket in group.values():
            vertex_bytes += len(bucket.verts) * 4
            index_bytes += len(bucket.indices) * 4
    for key, raw in placements:
        cls = classes.get(key)
        name = _prop(cls, "GeometryName", key).lower()
        matrix = mat4(raw)
        dynamic = _prop(cls, "Lighting", "").lower() == "dynamic"
        for source, group, far in ((models, buckets, False), (far_models, far_buckets, True)):
            for part in source.get(name) or source.get(key, ()):
                bucket = _material_bucket(group, part, dynamic and not far, far, vertex_limit=vertex_limit)
                vertex_bytes += len(part["positions"]) * bucket.stride * 4
                index_bytes += len(part["indices"]) * 4
                if max(vertex_bytes, index_bytes) > 512 * 1024 * 1024:
                    raise ValueError("scenery exceeds map geometry file capacity")
                bucket.add(part, matrix)


def _write_sky_traffic(out, config, missions, models, textures, common, layers, sides, replacement):
    """Keep each SkyObject's flight settings and admit only models in the
    mission's world, shared archives, active layers and selected side packages."""
    from extract import write_meshes, write_textures
    from zero_sky import _model_names, sky_objects

    flyers = []
    for obj in sky_objects(config):
        model = (obj["model"] or "").lower()
        if obj["count"] > 0 and models.get(model):
            flyers.append({**obj, "model": model})
    if not flyers and not replacement:
        return

    available = set()
    by_layer = {}
    if flyers:
        for data, spans in common:
            for span in spans:
                available.update(_model_names(data, *span))
        by_layer = {key.lower(): _model_names(data, *span) for key, (data, span) in layers.items()}
    drawn = {}
    for script, mission in (missions or {"": {}}).items():
        loaded = available.copy()
        for key in mission.get("layers", ()):
            loaded.update(by_layer.get(key.lower(), ()))
        if flyers:
            for side, names in mission.get("sides", {}).items():
                if side in sides:
                    for span in zero_swbf2.package_sections(sides[side], names):
                        loaded.update(_model_names(sides[side], *span))
        drawn[script] = [i for i, obj in enumerate(flyers) if obj["model"] in loaded]

    used = sorted({i for indices in drawn.values() for i in indices})
    number = {old: new for new, old in enumerate(used)}
    kept = [flyers[i] for i in used]
    names = sorted({obj["model"] for obj in kept})
    out.mkdir(parents=True, exist_ok=True)
    records, paths = {}, {}
    if names:
        records = write_meshes(models, names, out, "flyers", swbf2=True)
        wanted = {key for n in names for part in models[n] for key in material_textures(part)}
        paths = _write_textures_once(write_textures, textures, wanted, out / "textures")
    write_text_lf(out / "flyers.json", json.dumps({
        "flyers": kept,
        "missions": {script: [number[i] for i in indices] for script, indices in drawn.items()},
        "models": records,
        "textures": paths,
    }))


def extract_map_swbf2(name, shared, sides=(), sky_sub=None, manifest=None, manifests=None, with_scenery=False):
    """Extract a 2005 map (base world + every named mode layer) into
    PUBLIC/maps/<name>/, with the record of each mission (`manifest`, or
    `manifests` for several missions of the map)."""
    if manifests is None:
        manifests = [manifest] if manifest else []
    from extract import (
        Bucket,
        dome_models,
        low_res_terrain,
        map_archive,
        post_effects,
        save_mesh_buffers,
        terrain_buckets,
        side_archive,
        tree_lines,
        write_fish,
        write_textures,
    )

    out = PUBLIC / "maps" / name
    out.mkdir(parents=True, exist_ok=True)
    archive_path = map_archive(name)
    data = read_archive(archive_path)
    print(f"map {name} (swbf2, {archive_path.name})...", flush=True)

    assets = merged_assets(manifests, name)
    # The world's own name names its layers (a mod's add-on map may be fought in a world of another name).
    world_id = archive_path.stem.lower()
    # Added missions have a different script archive. Keep the shared world's
    # known package names as candidates without activating any extra layers.
    library_layers = (zero_addon.mod_world(name) or {}).get("libraryLayerNames", ())
    ws = zero_swbf2.world_sections(data, world_id, [*assets["layers"], *library_layers],
                                   name_parts=layer_name_parts(mission_archive(name)),
                                   keep_unnamed=True)
    zero_swbf2.requested_layers(ws["layers"], assets["layers"], name)
    # The other worlds a mod's missions of the map read, loaded beside its own (tools/zero_mod2.py world_plans).
    own_keys = [sec["name"] or sec["hash"] for sec in ws["layers"].values()]
    extra_worlds = _extra_worlds(name, manifests, read_archive, own_keys)
    base_sec = ws["base"]
    if base_sec is None:
        raise ValueError(f"{archive_path}: not a valid ucfb map archive")

    # Optional space skybox sub-archive (spa/spa_sky.lvl;<planet>)
    sky_bytes, sky_range, sky_source = _load_sky_subarchive(name, sky_sub=sky_sub or assets["sky"])

    # Every layer needs its placed entities, including ones that live in a
    # turret package which the opening mission itself does not request.
    animated_names = set()
    placed_types = set()
    world_sections = [(data, sec) for sec in [base_sec, *ws["layers"].values()]]
    world_sections += [(x["data"], sec) for x in extra_worlds for sec in [x["base"], *(s for _, s in x["layers"])]]
    for sec_data, sec in world_sections:
        motion = zero_swbf2.world_animations(sec_data, sec["worlds"])
        sec["motion"] = motion
        animated_names.update(b["object"].lower() for g in motion["groups"].values() for b in g["bindings"])
        for h in motion["hierarchies"]:
            animated_names.update(n.lower() for n in [h["parent"], *h["children"]])
        for _, wb, we in sec["worlds"]:
            placed_types.update(r["class"].lower() for r in instance_records(sec_data, wb, we))
    sources = [(data, list(iter_all_archives(data)))]
    sources.extend((x["data"], list(iter_all_archives(x["data"]))) for x in extra_worlds)
    if sky_bytes and sky_range:
        sources.append((sky_bytes, [sky_range]))
    for path in (zero_addon.mod_world(name) or {}).get("shared", []):
        archive = read_archive(Path(path))
        sources.append((archive, list(iter_all_archives(archive))))
    sources.extend((d, list(iter_all_archives(d))) for d in shared)
    sky_common = [(data, [base_sec["range"]]), *sources[1 + len(extra_worlds):]]
    sky_sides = {}
    defined = {k.lower() for d, spans in sources for k in zero_swbf2.read_all_classes(d, spans)["entc"]}
    for side in dict.fromkeys([*sides, "tur"]):
        path = side_archive(side)
        if path.exists():
            side_data = read_archive(path)
            requested = (placed_types - defined) | set(assets["sides"].get(side, ()))
            if requested:
                sources.append((side_data, zero_swbf2.package_sections(side_data, requested)))
                sky_sides[side] = side_data

    import zero_model
    previous = zero_model.KEEP_ENERGY_PARAMS
    cubes = {}
    try:
        zero_model.KEEP_ENERGY_PARAMS = with_scenery
        models, far_models, skeletons, textures, c_meshes, p_shapes, classes = _collect_section_resources(
            sources, parents=_parent_archives(), cubes=cubes,
            library_aliases=(zero_addon.mod_world(name) or {}).get("libraryImageAliases", ()))
    finally:
        zero_model.KEEP_ENERGY_PARAMS = previous
    _fix_material_textures((models, far_models), textures)
    for source in (models, far_models):
        for parts in source.values():
            zero_reflections.mark_surfaces(parts)
    if with_scenery:
        _write_energy(name, models, far_models)
    classes_by_lower = {}
    for class_id in classes["entc"]:
        resolved = zero_swbf2.resolve_class("entc", class_id, classes)
        classes_by_lower[class_id] = {**resolved, "base": resolved["engineBase"]}
    folded_models = {k.lower(): v for k, v in models.items()}
    folded_far_models = {k.lower(): v for k, v in far_models.items()}
    skeletons_by_lower = {k.lower(): v for k, v in skeletons.items()}

    # Parse base terrain, water, weather, sky, plan
    terrain = water = separate_water = None
    root_b, root_e = base_sec["range"]
    for t, b, e in chunks(data, root_b, root_e):
        if t == b"tern" and terrain is None:
            terrain = parse_terrain(data, b, e)
            if terrain is not None:
                water = parse_water(data, b, e, configs(data, b"fx__"))
            elif with_scenery:
                separate_water = parse_water(data, b, e, configs(data, b"fx__"))
    sky_config, sky_info, dome_info = _sky_sections(data, base_sec["range"], sky_bytes, sky_range)

    if terrain is not None and not value(dome_info, "TerrainEnable", [1])[0]:
        terrain = None
    weather = parse_weather(configs(data, b"fx__"), swbf2=True)

    # Base world records, regions, lights, paths, portals
    world_name = base_sec["worlds"][0][0] if base_sec["worlds"] else name
    base_records = []
    base_regions = []
    for _, wb, we in base_sec["worlds"]:
        base_records.extend(instance_records(data, wb, we, zero_swbf2.property_name))
        base_regions.extend(regions(data, wb, we))
    base_records, undefined_placed = _defined_placed(base_records, classes_by_lower)
    chains = []
    index = None
    for manifest in manifests:
        if not manifest.get("script"):
            continue
        if index is None:
            index = script_index(mission_archive(name).read_bytes())
        chain = script_chain(name, manifest, index, named_for=(zero_addon.mod_world(name) or {}).get("nameOf"))
        chains.append((manifest, chain))
    script_props = _space_script_props(chains, (zero_addon.mod_world(name) or {}).get("libraryScriptProps", ())) if terrain is None else set()
    _mark_script_props(base_records, classes_by_lower, script_props)
    scenery_records = [(None, rec) for rec in base_records]

    base_lights = []
    global_lights = {}
    for lrec in base_sec["lights"]:
        base_lights.extend(lrec["lights"])
        if lrec["global"]:
            global_lights.update(lrec["global"])

    bounds = _empty_bounds()
    for reg in base_regions:
        _update_region_bounds(bounds, reg)
    for pts in base_sec["paths"].values():
        for pt in pts:
            _update_bounds(bounds, pt[:3])
    if base_sec["portals"]:
        for sec in base_sec["portals"]["sectors"]:
            for px, pz in sec["points"]:
                _update_bounds(bounds, (px, sec["base"], pz))
                _update_bounds(bounds, (px, sec["base"] + sec["height"], pz))
        for ptl in base_sec["portals"]["portals"]:
            pos = ptl.get("position")
            if pos and len(pos) >= 3:
                hw = abs(float(ptl.get("width", 0.0))) * 0.5
                hh = abs(float(ptl.get("height", 0.0))) * 0.5
                _update_bounds(bounds, (pos[0] - hw, pos[1] - hh, pos[2] - hw))
                _update_bounds(bounds, (pos[0] + hw, pos[1] + hh, pos[2] + hw))

    base_planning = _write_planning(out, data, base_sec, bounds)
    border_props = tree_lines(data, classes_by_lower, base_sec["paths"])
    buckets, far_buckets, base_polys, base_stats, missing = _build_geometry_and_collision(
        base_records,
        classes_by_lower,
        folded_models,
        folded_far_models,
        skeletons_by_lower,
        c_meshes,
        p_shapes,
        bounds,
        animated_names,
        border_props,
    )

    painted, scenery, paint_layers = _painted_scenery(data, terrain, classes_by_lower, folded_models)
    scenery.extend(border_props)
    _bake_scenery(scenery, classes_by_lower, folded_models, folded_far_models, buckets, far_buckets)
    extra = list(far_buckets.values())
    if terrain:
        for p in terrain["positions"]:
            _update_bounds(bounds, p)
        for ground in terrain_buckets(terrain, out):
            ground.extra["material"] = {**swbf2_surface(0), "textureMode": "image" if ground.key[0] else "none"}
            extra.append(ground)
        if terrain["lumi"]:
            (out / "lumi.bin").write_bytes(terrain["lumi"])
        # Terrain collision buffer
        t_pos = array.array("f")
        t_idx = array.array("I")
        for p in terrain["positions"]:
            t_pos.extend(p)
        t_idx.extend(terrain["indices"])
        (out / "terrain_collision.bin").write_bytes(memoryview(t_pos))
        (out / "terrain_collision_index.bin").write_bytes(memoryview(t_idx))

    sky_bounds = _empty_bounds()
    # Sky dome models
    dome_texture = (value(dome_info, "Texture") or [None])[0]
    for layer_idx, (dome_model, follow) in enumerate(dome_models(dome_info)):
        dome_parts = (folded_models.get(dome_model.lower()) or []) if dome_model else []
        for part in dome_parts:
            flags = part["material"]["flags"] & (HARD_EDGED | TRANSPARENT | ADDITIVE) if layer_idx else 0
            texture = part["texture"] or dome_texture or ""
            dome = Bucket((texture, "", flags, (), (), "", False))
            dome.add(part, IDENTITY)
            for point in part["positions"]:
                _update_bounds(sky_bounds, point)
            dome.extra = {
                "sky": True,
                "material": {**part["material"], "textureMode": "image" if texture else part["material"]["textureMode"],
                             **({} if layer_idx else {"blendMode": "opaque", "alphaCutout": None})},
                **({"skyLayer": layer_idx} if layer_idx else {}),
                **({"skyFollow": follow} if follow else {}),
            }
            extra.append(dome)

    verts, indices, meshes = save_mesh_buffers(buckets, extra)
    (out / "geom.bin").write_bytes(memoryview(verts))
    (out / "index.bin").write_bytes(memoryview(indices))
    (out / "collision.bin").write_bytes(memoryview(base_polys["pos"]))
    (out / "collision_index.bin").write_bytes(memoryview(base_polys["idx"]))
    (out / "collision_poly.bin").write_bytes(memoryview(base_polys["poly"]))
    (out / "collision_mask.bin").write_bytes(base_polys.get("masks", b""))

    locl = zero_addon.localization(GAME, first=True)
    base_posts, base_placed = _summarize_placed_objects(base_records, classes_by_lower, locl, base_regions, animated_names)
    creatures = _Creatures(classes_by_lower, skeletons_by_lower, folded_models, [
        *(d for d, _ in sources),
        *(read_archive(path) for path in map(side_archive, dict.fromkeys([*sides, *assets["sides"]])) if path.exists())])
    creatures.add(base_records, base_placed)

    # Export all packages, including unreferenced packages whose spelling did not survive.
    all_class_names = {r["class"].lower() for r in base_records} | undefined_placed
    layers_out = {}
    layers_dir = out / "layers"
    layer_index = {}
    layer_errors = []
    layer_jobs = [(data, lsec, lsec["name"] or lsec["hash"], base_sec["paths"])
                  for lsec in sorted(ws["layers"].values(), key=lambda sec: sec["name"] or sec["hash"])]
    layer_jobs += [(x["data"], sec, key, {**base_sec["paths"], **x["base"]["paths"]})
                   for x in extra_worlds for key, sec in [(x["key"], x["base"]), *x["layers"]]]
    for data_l, lsec, lname, world_paths in layer_jobs:
        if data_l is data:
            layer_index[lsec["hash"]] = lname
        if lname in layers_out:
            raise ValueError(f"{name}: layer key {lname!r} collides with an unnamed package")
        if "nameError" in lsec:
            layer_errors.append(lsec["nameError"])
            print(lsec["nameError"]["message"], file=sys.stderr)
        folder = lname if re.fullmatch(r"[a-z0-9][a-z0-9_.-]*", lname) else lsec.get("hash") or f"{fnv1a(lname):08x}"
        l_records = []
        l_regions = []
        for _, wb, we in lsec["worlds"]:
            l_records.extend(instance_records(data_l, wb, we, zero_swbf2.property_name))
            l_regions.extend(regions(data_l, wb, we))
        l_records, l_undefined = _defined_placed(l_records, classes_by_lower)
        _mark_script_props(l_records, classes_by_lower, script_props)
        scenery_records.extend((lname, rec) for rec in l_records)
        all_class_names.update(r["class"].lower() for r in l_records)
        all_class_names.update(l_undefined)
        l_lights = []
        for lrec in lsec["lights"]:
            l_lights.extend(lrec["lights"])
        for reg in l_regions:
            _update_region_bounds(bounds, reg)
        for pts in lsec["paths"].values():
            for pt in pts:
                _update_bounds(bounds, pt[:3])

        lbuckets, lfar, lpolys, lstats, lmiss = _build_geometry_and_collision(
            l_records,
            classes_by_lower,
            folded_models,
            folded_far_models,
            skeletons_by_lower,
            c_meshes,
            p_shapes,
            bounds,
            animated_names,
        )
        l_verts, l_indices, l_meshes = save_mesh_buffers(lbuckets, list(lfar.values()))
        l_geom_file = l_idx_file = l_coll_file = None
        if l_meshes:
            ldir = layers_dir / folder
            ldir.mkdir(parents=True, exist_ok=True)
            (ldir / "geom.bin").write_bytes(memoryview(l_verts))
            (ldir / "index.bin").write_bytes(memoryview(l_indices))
            l_geom_file = f"layers/{folder}/geom.bin"
            l_idx_file = f"layers/{folder}/index.bin"
        if lpolys["idx"]:
            ldir = layers_dir / folder
            ldir.mkdir(parents=True, exist_ok=True)
            (ldir / "collision.bin").write_bytes(memoryview(lpolys["pos"]))
            (ldir / "collision_index.bin").write_bytes(memoryview(lpolys["idx"]))
            (ldir / "collision_poly.bin").write_bytes(memoryview(lpolys["poly"]))
            (ldir / "collision_mask.bin").write_bytes(lpolys.get("masks", b""))
            l_coll_file = f"layers/{folder}/collision.bin"

        l_posts, l_placed = _summarize_placed_objects(l_records, classes_by_lower, locl, base_regions + l_regions, animated_names)
        creatures.add(l_records, l_placed)
        # Resolve spawn paths referenced by layer command posts (against base + layer paths)
        combined_paths = {**world_paths, **lsec["paths"]}
        path_lookup = {k.lower(): v for k, v in combined_paths.items()}
        l_spawns = {}
        for post in l_posts:
            sp = post.get("spawnPath")
            if sp and sp.lower() in path_lookup:
                l_spawns[sp] = path_lookup[sp.lower()]

        layers_out[lname] = {
            "hash": lsec.get("hash"),
            "name": lsec.get("name"),
            "worlds": [w[0] for w in lsec["worlds"]],
            "worldAnimations": lsec["motion"],
            "instanceCount": len(l_records),
            "instances": _instances(l_records),
            "meshes": l_meshes,
            "geom": l_geom_file,
            "index": l_idx_file,
            "collision": l_coll_file,
            "collisionTriangles": len(lpolys["idx"]) // 3,
            "commandPosts": l_posts,
            "spawns": l_spawns,
            "paths": lsec["pathsDetail"],
            "regions": l_regions,
            **world_navigation_records(data_l, lsec["worlds"]),
            **_write_planning(out, data_l, lsec, bounds, f"layers/{folder}/planning.bin"),
            "lights": l_lights,
            "placedObjects": l_placed,
        }
        if lmiss:
            layers_out[lname]["missingModels"] = lmiss

    # Collect textures used by base + layer meshes, live objects, terrain, sky, weather
    wanted_tex = set()
    if dome_texture:
        wanted_tex.add(dome_texture)
    for m in meshes:
        wanted_tex |= set(m.get("layers") or [])
        if m.get("detail"):
            wanted_tex.add(m["detail"])
    low_res = (value(section(dome_info, "LowResTerrain"), "Texture") or [None])[0]
    if low_res:
        wanted_tex.add(low_res)
        _repair_terrain_overview(textures, low_res)
    if water:
        wanted_tex |= water_textures(water)
    wanted_tex |= weather_textures(weather)
    foliage = _foliage_cards(scenery_records, classes_by_lower, skeletons_by_lower, textures, painted)
    wanted_tex.update(c["Texture"] for c in foliage["classes"].values())
    if paint_layers:
        foliage["layers"] = paint_layers

    # Also collect live placed object models (turrets, destructible systems, shields, doors, props)
    # into props.json + props.bin / props_index.bin
    live_models = {}
    all_placed = base_placed + [p for l in layers_out.values() for p in l["placedObjects"]]
    # An animation group none of whose objects any world places animates nothing in the game.
    placed_names = {(p.get("name") or "").lower() for p in all_placed}
    for _, sec in world_sections:
        groups = sec["motion"]["groups"]
        for group_name in [g for g, v in groups.items() if v["bindings"]
                           and not any(b["object"].lower() in placed_names for b in v["bindings"])]:
            print(f"  {name}: animation group {group_name} has no placed object; left out", flush=True)
            del groups[group_name]
    if zero_addon.is_mod_run():
        _omit_unresolved_duplicate_bindings(name, [sec["motion"] for _, sec in world_sections])
        _mod_capture_regions(name, base_posts, base_regions, layers_out.values())
    # Variant and detachable meshes are already placed relative to the live object's model.
    variant_keys = {"DestroyedGeometryName", "UnbuiltGeometryName", "ChunkGeometryName",
                    "CarriedGeometryName", "DroppedInLandingZoneGeometryName", "HoloImageGeometry"}
    live_model_names = set()
    # The class whose collision lists a live model's pieces follow: that of the earliest placed object drawn with it.
    live_model_class = {}
    for obj in all_placed:
        cls = classes_by_lower.get(obj["class"].lower(), {})
        model = (obj.get("model") or obj["class"]).lower()
        live_model_class.setdefault(model, cls)
        if model in folded_models:
            live_model_names.add(model)
        for key, reference in cls.get("props", ()):
            key = zero_swbf2.ODF_SPELLINGS.get(key.lower(), key)
            if key not in variant_keys or not reference.split():
                continue
            variant = reference.split()[0].lower()
            if variant in folded_models:
                live_model_names.add(variant)
                if key in ("DestroyedGeometryName", "UnbuiltGeometryName"):
                    for part in folded_models[variant]:
                        for point in part["positions"]:
                            _update_bounds(bounds, transform_point(obj["matrix"], point))
    asteroid_class_names = _asteroid_fill_classes(manifests, classes_by_lower)
    # A mission added to the game's world shares its complete live mesh pack.
    # Only resolve the library's known field classes from this world's loaded
    # catalog. Keep the added mission's own script and class export scoped to it.
    library_asteroids = (zero_addon.mod_world(name) or {}).get("libraryAsteroids", ())
    for cl in dict.fromkeys([*library_asteroids, *asteroid_class_names]):
        cls = classes_by_lower.get(cl)
        if not cls or (cls.get("base") or "").lower() != "asteroid":
            continue
        geom = _prop(cls, "GeometryName")
        model = (geom.split()[0] if isinstance(geom, str) and geom.split() else cl).lower()
        if model in folded_models:
            live_model_names.add(model)
            live_model_class.setdefault(model, cls)
        for key, reference in cls.get("props", ()):
            key = zero_swbf2.ODF_SPELLINGS.get(key.lower(), key)
            if key not in variant_keys or not isinstance(reference, str) or not reference.split():
                continue
            variant = reference.split()[0].lower()
            if variant in folded_models:
                live_model_names.add(variant)
    live_model_names = sorted(live_model_names)
    for mname in live_model_names:
        live_models[mname] = folded_models[mname]

    from extract import write_meshes
    prop_mesh_records = write_meshes(live_models, live_model_names, out, "props", swbf2=True) if live_model_names else {}
    prop_attributes = _write_prop_attributes(live_models, prop_mesh_records, skeletons_by_lower, out)
    # Also pack live object collision meshes/shapes so destructible systems & shields have collision
    prop_coll = {}
    from extract import new_polys
    prop_polys = new_polys()
    for mname in live_model_names:
        cls = live_model_class.get(mname)
        meshes_for_model = c_meshes
        if mname not in c_meshes and mname not in p_shapes:
            fallback = _asteroid_faces(cls, live_models[mname])
            if not fallback:
                continue
            meshes_for_model = {mname: fallback}
        start_tri = len(prop_polys["idx"]) // 3
        _place_collision(mname, IDENTITY, meshes_for_model, p_shapes, skeletons_by_lower.get(mname), prop_polys, cls)
        end_tri = len(prop_polys["idx"]) // 3
        if end_tri > start_tri:
            prop_coll[mname] = {"firstTriangle": start_tri, "triangleCount": end_tri - start_tri}
    for obj in all_placed:
        model = (obj.get("model") or obj["class"]).lower()
        info = prop_coll.get(model)
        if info:
            first = info["firstTriangle"] * 3
            for vertex in set(prop_polys["idx"][first:first + info["triangleCount"] * 3]):
                p = prop_polys["pos"][3 * vertex:3 * vertex + 3]
                _update_bounds(bounds, transform_point(obj["matrix"], p))
    if prop_polys["idx"]:
        (out / "props_collision.bin").write_bytes(memoryview(prop_polys["pos"]))
        (out / "props_collision_index.bin").write_bytes(memoryview(prop_polys["idx"]))
        (out / "props_collision_poly.bin").write_bytes(memoryview(prop_polys["poly"]))
        (out / "props_collision_mask.bin").write_bytes(prop_polys.get("masks", b""))

    # Full ODF class definitions for every class placed on the map (base + all layers)
    # plus resolved script-only asteroid fill classes and genuinely available children.
    map_classes_out = {}
    exported_class_names = sorted(all_class_names | set(asteroid_class_names))
    for cl in exported_class_names:
        cls = classes_by_lower.get(cl)
        if cls:
            map_classes_out[cl] = {
                "base": cls.get("base"),
                "parents": cls["parents"],
                "properties": [[k, v] for k, v in cls.get("props", ())],
            }

    world_meshes = {"": meshes, **{key: layer["meshes"] for key, layer in layers_out.items()}}
    groups = [*world_meshes.values(), *prop_mesh_records.values()]
    reflection_paths = zero_reflections.write_surfaces(out, groups, cubes)
    library = zero_addon.mod_world(name) or {}
    _keep_library_bare_surfaces(world_meshes, library.get("libraryBareWorldParts", ()))
    _keep_library_bare_surfaces(prop_mesh_records, library.get("libraryBarePropParts", ()))
    for parts in groups:
        for part in parts:
            wanted_tex.update(material_textures(part))
    write_text_lf(out / "props.json", json.dumps({
        "family": "swbf2",
        "models": prop_mesh_records,
        **prop_attributes,
        "collision": prop_coll,
        "instances": base_placed,
        **creatures.write(out),
    }))

    sky_texture = next((m["texture"] for m in meshes if m.get("sky") and m.get("texture")), None)
    minimap_texture = f"{world_name}_map"
    wanted_tex.add(minimap_texture)
    texture_paths = _write_textures_once(write_textures, textures, wanted_tex, out / "textures")
    texture_paths.update(reflection_paths)
    write_fish(name, textures, _manifest_fish(manifests))
    if with_scenery:
        _write_water(name, separate_water if water is None else None, textures)
        _write_haze(name, data, scenery_records, classes_by_lower, textures)
        _write_domes(name, dome_info, folded_models)
        _write_attached(name, scenery_records, classes_by_lower, skeletons_by_lower, folded_models,
                        textures, {key.lower() for key in texture_paths}, cubes)

    _update_motion_bounds(bounds, [sec["motion"] for _, sec in world_sections],
                          all_placed, live_models, prop_coll, prop_polys,
                          render_only=sky_bounds if zero_addon.is_mod_run() else None)
    for manifest in manifests:
        _update_manifest_flight_bounds(bounds, manifest)
    shared_bounds = library.get("libraryBounds")
    world_bounds = _finalize_bounds(bounds, shared_bounds)
    if math.isfinite(sky_bounds[0][0]):
        for point in sky_bounds:
            _update_bounds(bounds, point)
    path_names = {fnv1a(n): n for n in base_sec["paths"]}
    boundary = child(data, root_b, root_e, b"bnd_")
    boundary_ids = zero_swbf2.boundary_paths(data, *boundary) if boundary else []
    manifest_out = {
        "family": "swbf2",
        "name": name,
        "world": world_name,
        "worldAnimations": base_sec["motion"],
        "stride": 32,
        "bounds": world_bounds,
        "wireBounds": world_bounds,
        "renderBounds": _finalize_bounds(bounds, shared_bounds),
        "boundaryPaths": [path_names.get(h, f"{h:08x}") for h in boundary_ids],
        "meshes": meshes,
        "textures": texture_paths,
        "sky": texture_paths.get(sky_texture),
        "skySource": sky_source,
        # The sky draws the game's star field when its dome settings have a Stars block.
        "stars": bool(section(dome_info, "Stars")),
        "spawns": base_sec["paths"],
        "paths": base_sec["pathsDetail"],
        "regions": base_regions,
        **world_navigation_records(data, base_sec["worlds"]),
        **base_planning,
        "deathRegions": [r for r in base_regions if "death" in r["name"].lower()],
        "commandPosts": base_posts,
        "placedObjects": base_placed,
        "instances": _instances(base_records),
        "worlds": [w[0] for w in base_sec["worlds"]],
        "lights": base_lights,
        "globalLights": global_lights,
        "lighting": _lighting_from_swbf2(sky_info, base_lights, global_lights),
        "distance": {
            "nearScene": value(sky_info, "NearSceneRange"),
            "farScene": value(sky_info, "FarSceneRange"),
            "lowRes": low_res_terrain(section(dome_info, "LowResTerrain"), texture_paths),
        },
        "post": post_effects(configs(data, b"fx__")),
        "water": water,
        "weather": weather,
        **({"foliage": foliage} if foliage["instances"] or paint_layers else {}),
        "layers": layers_out,
        "layerIndex": layer_index,
        "layerErrors": layer_errors,
        "classes": map_classes_out,
        "missions": {},
    }
    for manifest, chain in chains:
        chain.write(PUBLIC)
        for record in chain.manifest["scripts"]:
            if "error" in record:
                print(f"{manifest['script']}: {record['error']}", flush=True)
        manifest_out["missions"][manifest["script"]] = {**mission_assets(manifest, name), **chain.record(),
                                                        **({"sideReads": manifest["sideReads"]} if manifest.get("sideReads") else {}),
                                                        "layers": _mission_layers(manifest, name, extra_worlds),
                                                        **_planning_order(manifest, name, extra_worlds)}
    if base_sec["portals"] is not None:
        manifest_out["portals"] = base_sec["portals"]
    if terrain and terrain["lumi"] and value(dome_info, "TerrainColorDarkening") is not None:
        manifest_out["lumi"] = {"file": "lumi.bin", **terrain["grid"]}
    unresolved = sorted(all_class_names - set(map_classes_out))
    if unresolved:
        manifest_out["missingClasses"] = unresolved
    if missing:
        manifest_out["missingModels"] = missing

    _write_sky_traffic(out / "sky", sky_config, manifest_out["missions"], folded_models, textures,
                       sky_common, {key: (d, sec["range"]) for d, sec, key, _ in layer_jobs},
                       sky_sides, with_scenery)
    zero_swbf2.write_animation_banks([(data, iter_all_archives(data))], out)
    vehicles = vehicle_pack(classes_by_lower, classes, skeletons_by_lower, p_shapes, c_meshes, sources, folded_models)
    manifest_out.update(write_pack(out, vehicles))
    manifest_out["unresolvedParents"] = _write_classes(out, classes)
    write_map_art(out / "hud", classes, textures, GAME, sources,
                  loose=loose_textures(textures, (models, far_models), wanted_tex))
    write_if_changed(out / "map.json", json.dumps(manifest_out).encode("utf-8"))
    print(
        f"  swbf2 map {name}: base meshes={len(meshes)} tris={len(indices)//3} "
        f"coll_tris={len(base_polys['idx'])//3} lights={len(base_lights)} "
        f"paths={len(base_sec['paths'])} layers={sorted(layers_out.keys())} "
        f"wireBounds={world_bounds['min']}..{world_bounds['max']}",
        flush=True,
    )
    return set()


# ---------------------------------------------------------------- sides and classes


def _write_classes(out, classes):
    """Own ordered properties, inherited vehicle sections and explicit parent errors."""
    table = {tag: {name: {"name": cls["name"], "base": cls["base"], "properties": cls["props"]}
                   for name, cls in bucket.items()} for tag, bucket in classes.items()}
    problems = []
    for tag, bucket in classes.items():
        for name in sorted(bucket):
            resolved = zero_swbf2.resolve_class(tag, name, classes)
            if tag == "entc":
                sections = vehicle_sections(resolved, classes)
                if sections is not None:
                    table[tag][name]["vehicleSections"] = sections
            problem = resolved.get("parentProblem")
            if problem:
                problems.append({"kind": tag, "class": name, **problem})
    write_text_lf(out / "classes.json", json.dumps(table))
    return problems


def _weapon_chain_swbf2(weapon_name, all_classes, unresolved):
    """Build a weapon record keeping EVERY ODF key/value from wpnc -> ordc -> expc,
    with 2005 ODF parent inheritance resolved."""
    if not weapon_name:
        return None
    wcls = zero_swbf2.resolve_class("wpnc", weapon_name, all_classes)
    if wcls is None:
        return None
    wprops = _prop_dict(wcls)
    rec = {
        "class": wcls["name"],
        "base": wcls["engineBase"],
        "parents": wcls.get("parents") or [],
        "properties": [[k, v] for k, v in wcls.get("props", ())],
        **{k: v for k, v in wprops.items() if k not in ("class", "base", "parents", "properties")},
    }
    for ord_key, field in (("OrdnanceName", "ordnance"), ("SecondaryOrdnanceName", "secondaryOrdnance")):
        oname = wprops.get(ord_key)
        if not oname:
            continue
        ocls = zero_swbf2.resolve_class("ordc", oname, all_classes) or zero_swbf2.resolve_class("entc", oname, all_classes)
        if ocls is None:
            unresolved.add((wcls["name"], wcls["name"], ord_key, oname))
            continue
        oprops = _prop_dict(ocls)
        orec = {
            "class": ocls["name"],
            "base": ocls["engineBase"],
            "parents": ocls.get("parents") or [],
            "properties": [[k, v] for k, v in ocls.get("props", ())],
            **{k: v for k, v in oprops.items() if k not in ("class", "base", "parents", "properties")},
        }
        for ekey in ("Explosion", "ExplosionName", "ExplosionExpire", "ExplosionImpact", "ExplosionTrigger", "ExplosionDeath"):
            ename = oprops.get(ekey)
            if ename:
                ecls = zero_swbf2.resolve_class("expc", ename, all_classes)
                if ecls is None:
                    unresolved.add((wcls["name"], ocls["name"], ekey, ename))
                else:
                    eprops = _prop_dict(ecls)
                    orec[ekey] = {
                        "class": ecls["name"],
                        "base": ecls["engineBase"],
                        "parents": ecls.get("parents") or [],
                        "properties": [[k, v] for k, v in ecls.get("props", ())],
                        **{k: v for k, v in eprops.items() if k not in ("class", "base", "parents", "properties")},
                    }
        rec[field] = orec
    return rec


def _combo_actions(machine):
    for group in ("animations", "offhandAnimations", "throwAnimations"):
        for record in machine[group]:
            yield None, group, record

    def walk(nodes):
        for node in nodes:
            if node["key"] in ("Animation", "DeflectAnimation", "OffhandAnimation", "ThrowAnimation"):
                yield node
            yield from walk(node.get("children", ()))

    for state in machine["states"]:
        for record in walk(state.get("children", ())):
            yield state["name"], record["key"], record


# The game's own weapon stances. Any other name is one a melee weapon registered earlier.
BUILT_IN_STANCES = frozenset({"rifle", "bazooka", "tool", "pistol", "melee"})


def combo_banks(value):
    """The banks a ComboAnimationBank plays from: the one it names, then its parent stance's. A mod's
    weapon can build its stance on another weapon's ("human_doublesabre sabre ..." on human_sabre)."""
    prefix, mode = value.split()[:2]
    if mode.lower() in BUILT_IN_STANCES or "_" not in prefix:
        return [prefix]
    return list(dict.fromkeys((prefix, f"{prefix.rsplit('_', 1)[0]}_{mode}")))


def shared_combo_banks(weapon, banks):
    """The banks of an army a mod's melee weapon names, wherever they came from: the game looks a bank up
    among all a battle loaded, not only in the soldier's own package."""
    if not zero_addon.is_mod_run():
        return {}
    wanted = {name.lower() for value in _prop_list({"props": weapon["properties"]}, "ComboAnimationBank")
              if len(value.split()) == 3 for name in combo_banks(value)}
    return {name: bank for name, bank in banks.items() if name.lower() in wanted}


def _combo_bindings(weapon, combos, available_banks, fps, animation_name=None):
    bindings = []
    clips = {bank: {clip["crc"]: clip for clip in record["clips"]} for bank, record in available_banks.items()}
    for key, value in weapon["properties"]:
        if key != "ComboAnimationBank":
            continue
        words = value.split()
        if len(words) != 3:
            continue
        prefix, mode, machine = words
        combo = f"{fnv1a(machine):08x}"
        binding = {"bank": prefix, "mode": mode, "machine": machine, "combo": combo, "clips": {},
                   "clipTiming": {}, "stateAnimations": {}, "unresolvedAnimations": []}
        bindings.append(binding)
        if combo not in combos:
            binding["missingMachine"] = True
            continue
        named = combo_banks(value)
        namespaces = []
        for suffix in (name.rsplit("_", 1)[-1] for name in named):
            namespaces += [(bank, bank if bank.endswith("_" + suffix) else f"{bank}_{suffix}") for bank in clips]
        # Stable within each tier: the hero package's authored bank order,
        # with its selected AnimationName first and the common prefix last.
        shared = [name.lower() for name in named]
        priority = sorted(clips, key=lambda b: (b.lower() != (animation_name or "").lower(),
                                                shared.index(b.lower()) + 1 if b.lower() in shared else 0))
        rank = {bank: i for i, bank in enumerate(priority)}
        for state, role, record in _combo_actions(combos[combo]):
            values = record.get("values", ())
            if not values or not isinstance(values[0], str):
                raise ValueError(f"{machine} {state or role}: animation has no clip name")
            action = values[0]
            if action not in binding["clips"]:
                stem = action.removesuffix("_upper").removesuffix("_lower")
                matches = []
                for bank, namespace in namespaces:
                    for variant in dict.fromkeys((action, action + "_full", stem + "_full")):
                        clip = f"{crc(namespace + '_' + variant):08x}"
                        if clip in clips[bank]:
                            matches.append({"bank": bank, "crc": clip})
                usable = [m for m in matches if clips[m["bank"]][m["crc"]]["frames"] > 0]
                part = None
                if not usable and stem == action:
                    # A bank can hold an action only as its upper-body clip (a mod's munge of a
                    # stock clip): the action plays that clip over the legs' own motion.
                    for bank, namespace in namespaces:
                        clip = f"{crc(namespace + '_' + action + '_upper'):08x}"
                        if clip in clips[bank]:
                            matches.append({"bank": bank, "crc": clip})
                    usable = [m for m in matches if clips[m["bank"]][m["crc"]]["frames"] > 0]
                    part = "upper" if usable else None
                binding["clips"][action] = matches
                timing = None
                if usable:
                    chosen = min(usable, key=lambda m: rank[m["bank"]])
                    timing = {**chosen, "frames": clips[chosen["bank"]][chosen["crc"]]["frames"], "fps": fps}
                    if part:
                        timing["part"] = part
                binding["clipTiming"][action] = timing
            if state is not None:
                playback = "once"
                for child in record.get("children", ()):
                    if child["key"] == "Loop":
                        mode_args = child.get("values", [])
                        if mode_args and mode_args != ["FinalFrame"]:
                            raise ValueError(f"{machine} {state} {action}: unknown Loop arguments {mode_args}")
                        playback = "holdFinalFrame" if mode_args else "loop"
                binding["stateAnimations"].setdefault(state, []).append({"name": action, "key": role, "playback": playback})
            if binding["clipTiming"][action] is None:
                binding["unresolvedAnimations"].append({"machine": machine, "state": state, "name": action})
    return bindings


def _loadout_swbf2(props, soldier=False):
    """Extract ordered weapon slots from a 2005 unit/vehicle/turret class's props.

    Soldier classes default an omitted WeaponChannel to 0 (primary trigger) and
    clamp channels greater than 1 back to 0. Vehicles, turrets, and walker
    droids default each WeaponSection to its section index.

    A soldier's WeaponSection numbers one of his slots, the same ones WeaponName1..N
    fill: a class that names a slot again takes its parent's weapon out of it.
    """
    slots = []
    # Numbered WeaponName / WeaponName1..N (soldiers & heroes)
    numbered = {}
    sections = []
    cur_sec = None
    soldier_slot = 0
    for k, v in props:
        k = k.lower()
        if soldier and k == "weaponsection":
            soldier_slot = int(v) if v.strip().isdigit() else 0
        elif soldier and soldier_slot and k in ("weaponname", "weaponammo", "weaponchannel"):
            row = numbered.setdefault(soldier_slot, {})
            row[k.removeprefix("weapon").replace("name", "weapon")] = v
            if k == "weaponname":
                row["section"] = v and str(soldier_slot)
        elif k == "weaponsection":
            cur_sec = {"section": v, "weapons": []}
            sections.append(cur_sec)
        elif k.startswith("weaponname"):
            suffix = k[len("WeaponName"):]
            if cur_sec is not None and not suffix:
                cur_sec["weapons"].append({"weapon": v})
            else:
                idx = int(suffix) if suffix.isdigit() else 0
                numbered.setdefault(idx, {})["weapon"] = v
                numbered[idx].pop("section", None)
        elif k.startswith("weaponammo"):
            suffix = k[len("WeaponAmmo"):]
            if cur_sec is not None and not suffix and cur_sec["weapons"]:
                cur_sec["weapons"][-1]["ammo"] = v
            else:
                idx = int(suffix) if suffix.isdigit() else 0
                numbered.setdefault(idx, {})["ammo"] = v
        elif k.startswith("weaponchannel"):
            suffix = k[len("WeaponChannel"):]
            if cur_sec is not None and not suffix and cur_sec["weapons"]:
                cur_sec["weapons"][-1]["channel"] = v
            else:
                idx = int(suffix) if suffix.isdigit() else 0
                numbered.setdefault(idx, {})["channel"] = v

    def _channel(raw, default):
        ch = int(float(raw)) if raw else default
        if soldier:
            return 1 if ch == 1 else 0
        return ch

    for idx in sorted(numbered):
        if numbered[idx].get("weapon"):
            section = numbered[idx].get("section")
            slots.append({
                "slot": idx,
                **({"weaponSection": section} if section else {}),
                "weapon": numbered[idx]["weapon"],
                "ammo": int(float(numbered[idx].get("ammo", 0))) if numbered[idx].get("ammo") else 0,
                "channel": _channel(numbered[idx].get("channel"), 0),
            })
    for sidx, sec in enumerate(sections):
        for w in sec["weapons"]:
            if w.get("weapon"):
                slots.append({
                    "slot": len(slots) + 1,
                    "weaponSection": sec["section"],
                    "weapon": w["weapon"],
                    "ammo": int(float(w.get("ammo", 0))) if w.get("ammo") else 0,
                    "channel": _channel(w.get("channel"), sidx),
                })
    return slots


def classes_from_manifest(manifest, side=None):
    """Extract class names requested by a bfe-script-tool manifest JSON.
    Reads ReadDataFile("SIDE\\<side>.lvl", cls1, cls2, ...), AddUnitClass,
    SetHeroClass, and SetupTeams calls."""
    wanted = []
    calls = manifest.get("calls") or []
    for call in calls:
        fn = call.get("function") or call.get("name") or ""
        args = call.get("args") or []
        if fn == "ReadDataFile" and args and isinstance(args[0], str):
            path = args[0].split(";", 1)[0].replace("/", "\\").lower()
            if path.startswith("side\\") and path.endswith(".lvl"):
                arc_side = Path(path.replace("\\", "/")).stem.lower()
                if side is None or arc_side == side.lower():
                    for a in args[1:]:
                        if isinstance(a, str) and a not in wanted:
                            wanted.append(a)
        elif fn in ("AddUnitClass", "SetHeroClass") and len(args) >= 2 and isinstance(args[1], str):
            cls = args[1]
            if (side is None or cls.lower().startswith(side.lower() + "_")) and cls not in wanted:
                wanted.append(cls)
    return wanted


def borrowed_banks(data, sections, selected, all_classes):
    """A mod's soldiers can name an animation bank that only the game's armies their missions read
    carry (the game keeps one table of loaded banks): those banks, from BFE_MOD_PARENTS, as
    (archive, [chunk range]) sources for write_animation_banks. A hero's weapon names one as well: many
    packs count on the common saber moves of a stock hero loaded for the same battle."""
    def bank_ranges(source, spans):
        found = {}
        for start, stop in spans:
            for tag, b, e in chunks(source, start, stop):
                name = child(source, b, e, b"NAME") if tag == b"zaa_" else None
                if name:
                    found.setdefault(cstr_at(source, *name).lower(), (b - 8, e))
        return found
    own = bank_ranges(data, sections)
    wanted = set()
    for name in selected:
        cls = zero_swbf2.resolve_class("entc", name, all_classes) or {}
        names = [value for key, value in cls.get("props", [])
                 if key in ("AnimationName", "CustomAnimationBank") and value]
        if (cls.get("engineBase") or "").lower() == "soldier":
            for slot in _loadout_swbf2(cls["props"], soldier=True):
                weapon = zero_swbf2.resolve_class("wpnc", slot["weapon"], all_classes)
                for value in _prop_list(weapon, "ComboAnimationBank"):
                    names += combo_banks(value) if len(value.split()) == 3 else []
        wanted.update(name.lower() for name in names if name.lower() not in own)
    extra = []
    for path in [p for p in os.environ.get("BFE_MOD_PARENTS", "").split(os.pathsep) if p.strip()]:
        if not wanted:
            break
        parent = read_archive(Path(path))
        for name, span in bank_ranges(parent, list(iter_all_archives(parent))).items():
            if name in wanted:
                extra.append((parent, [span]))
                wanted.discard(name)
    return extra


def common_bank_names():
    """The animation banks every army can name, as the engine matches them (`human_0` also as `human`): the
    library's and the mod's own. None when neither is prepared."""
    names, found = set(), False
    for root in {PUBLIC, Path(os.environ.get("BFE_BASE_CONTENT", "").strip() or PUBLIC)}:
        try:
            banks = json.loads((root / "common/anim_banks.json").read_text(encoding="utf-8"))["banks"]
        except (OSError, ValueError, KeyError):
            continue
        found = True
        names.update(name.lower() for name in banks)
    return names | {re.sub(r"(?<=.)_[0-9]+$", "", name) for name in names} if found else None


def without_lost_banks(props, loaded):
    """A mod's soldier can name an animation bank no archive its missions read holds. The game finds none
    and keeps the soldier's usual animations: its properties without that name."""
    return [(k, v) for k, v in props
            if k.lower() not in ("animationname", "customanimationbank") or not v or v.lower() in loaded]


def lent_without_body(cls, held, skeleton, rig):
    """Whether a soldier a mission asks this archive for is only described by another one: no class of
    the archive's own, and nothing here to hold a weapon with. The game loads nothing for such a request."""
    if (cls["engineBase"] or "").lower() != "soldier" or cls["name"].lower() in held:
        return False
    try:
        return not attachment("hp_weapons", skeleton, rig)
    except ValueError:
        return True


def _attachment_rig(props, animation_rigs):
    """A soldier can name its full animation rig through AnimationName alone.
    The actor mesh may omit hard points which this rig carries."""
    for field in ("SkeletonName", "AnimationName"):
        name = (props.get(field) or "").lower()
        if name and name in animation_rigs:
            return animation_rigs[name]
    return None


def _add_cloth(by_model, piece):
    """Keep the full-detail surface once, including distinct pieces with a shared name."""
    if not piece:
        return
    model = piece["model"].lower()
    if not model or any(re.search(r"lowd$|(?:low|lod)[123](?:_|$)", name, re.I)
                        for name in (model, piece["name"])):
        return
    pieces = by_model.setdefault(model, [])
    if piece not in pieces:
        pieces.append(piece)


def _model_cloth(data, sections, wanted=None):
    """A second package can repeat a model with different clothing. Match collect_models'
    first definition while still accepting standalone CLTH meshes."""
    from ucfb import node_name

    owners = {}
    records = []
    for span in sections:
        for tag, b, e in chunks(data, *span):
            if tag == b"modl" and len(sections) > 1 and (name := node_name(data, b, e)):
                owners.setdefault(name.lower(), span)
            elif tag == b"CLTH" and (info := child(data, b, e, b"INFO")):
                model = cstr_at(data, *info).lower()
                if wanted is None or model == wanted:
                    records.append((model, span, b, e))
    by_model = {}
    for model, span, b, e in records:
        if owners.get(model, span) == span:
            _add_cloth(by_model, zero_swbf2.parse_cloth(data, b, e))
    return by_model


def _unit_cloth(cls, model, classes, by_model):
    """AttachedMesh scopes an ODF to a wearer. Only GeometryName can add a separate mesh."""
    pieces = list(by_model.get(model, ()))
    extra = {}
    for name in _prop_list(cls, "ClothODF"):
        cloth = zero_swbf2.resolve_class("entc", name, classes)
        if not cloth or (cloth["engineBase"] or "").lower() != "cloth":
            continue
        owner = _prop(cloth, "AttachedMesh", "").lower()
        if owner and owner != model:
            continue
        mesh = _prop(cloth, "GeometryName", "").lower()
        if mesh != model and mesh in by_model and mesh not in extra:
            extra[mesh] = name
            pieces.extend(by_model[mesh])
    return pieces, extra


def write_skin_cloth(data, sections, model, skeleton, stem, texture_id):
    """Write the selected actor's own CLTH records beside its buffers, scoped like its textures."""
    model = model.lower()
    sections = list(sections)
    by_model = _model_cloth(data, sections, model)
    pieces = []
    if model in by_model:
        normalized, _ = _soldier_root_named(skeleton, [])
        joints = {name.lower(): actual for name, actual in zip(skeleton["names"], normalized["names"])}
        classes = zero_swbf2.class_catalog([(data, sections)])
        for piece in by_model[model]:
            if (len(piece["fixedPoints"]) != len(piece["fixedWeights"])
                    or any(joint.lower() not in joints for joint in (piece["parent"], *piece["fixedWeights"]))):
                print(f"  {model}: missing attachment or pin for cloth {piece['name']}", flush=True)
                continue
            piece["parent"] = joints[piece["parent"].lower()]
            piece["fixedWeights"] = [joints[name.lower()] for name in piece["fixedWeights"]]
            for shape in piece["collision"]:
                shape["parent"] = joints.get(shape["parent"].lower(), shape["parent"])
            if piece["texture"]:
                piece["textureKey"] = texture_id(piece["texture"])
            # A skin can bring its own settings. Otherwise the class is in the wearer's side.
            cloth = zero_swbf2.resolve_class("entc", piece["name"], classes)
            if (cloth and (cloth["engineBase"] or "").lower() == "cloth"
                    and _prop(cloth, "AttachedMesh", model).lower() == model):
                piece["properties"] = cloth["props"]
            pieces.append(piece)
    # Even a bare replacement may have the same authored name as a clothed body.
    write_text_lf(Path(f"{stem}.cloth"), json.dumps({model: pieces}))


def selected_side_classes(data, sections, requests, catalog, *, whole=False):
    """Expand package-only requests for both actor export and the mission's effect walk. Each class of such a
    package is recorded as the package's, one requested by its own name too: a mission may ask for either."""
    selected = list(dict.fromkeys(requests))
    via_package = {}

    def playable(name):
        cls = zero_swbf2.resolve_class("entc", name, catalog)
        return ("_default" not in name.lower()
                and ((cls or {}).get("engineBase") or "").lower() in PLAYABLE_SIDE_BASES)

    if not selected:
        own = zero_swbf2.read_all_classes(data, sections)["entc"]
        return [name for name in sorted(own) if playable(name)], via_package
    packages = {h: (b, e) for h, b, e in named_subarchives(data) if (b, e) in sections}
    mod = zero_addon.is_mod_run()
    for request in list(selected):
        span = packages.get(fnv1a(request))
        if span is None or zero_swbf2.resolve_class("entc", request, catalog) is not None:
            continue
        for name in zero_swbf2.read_all_classes(data, [span])["entc"]:
            if playable(name):
                # A mod's unit index uses lower-case class names. Its package
                # lookup and first-person requests must use the same spelling.
                if mod:
                    name = name.lower()
                via_package.setdefault(name, request.lower())
                if name not in selected:
                    selected.append(name)
    if whole:
        # Other missions read the same file without a package list. Keep
        # package membership above for missions with a narrower selection.
        own = zero_swbf2.read_all_classes(data, sections)["entc"]
        known = {name.lower() for name in selected}
        selected.extend(name for name in sorted(own) if name.lower() not in known and playable(name))
    return selected, via_package


def name_only_tracks(defs, rigs):
    """Keep a rig part's material name only where a wheel section of its class moves that material."""
    moving = {}
    for unit in defs.values():
        for key, value in unit.get("properties") or ():
            if key.lower() in ("wheeltexture", f"{fnv1a('WheelTexture'):08x}"):
                moving.setdefault((unit.get("model") or "").lower(), set()).add(value.strip().lower())
    for model, parts in rigs.items():
        for part in parts:
            if part.get("materialName") not in moving.get(model, ()):
                part.pop("materialName", None)


def _craft_rig_models(defs, models, skeletons, animation_banks):
    """Only bind named model skeletons. A bank name or a root node is not a model alias."""
    banks = {k.lower(): v for k, v in animation_banks.items()}
    selected = set()
    for name, unit in defs.items():
        base = (unit.get("base") or "").lower()
        if base not in RIGGED_BASES:
            continue
        model = (unit.get("model") or "").lower()
        skeleton = skeletons.get(model)
        # Match craft_takeoff's choice of the first AnimationName.
        animation = next((v for k, v in unit.get("properties", ()) if k.lower() == "animationname"), "")
        if not models.get(model) or not skeleton or not skeleton.get("names"):
            if animation:
                missing = "model geometry" if not models.get(model) else "model skeleton"
                print(f"vehicle {name} model {model or '<unset>'}: cannot bind AnimationName "
                      f"{animation}, missing {missing}", flush=True)
            continue
        selected.add(model)
        if not animation or base not in ("flyer", "commandflyer"):
            continue
        bank = banks.get(animation.lower())
        if bank is None:
            print(f"vehicle {name} model {model}: missing animation bank {animation}", flush=True)
            continue
        tracks = next((clip["tracks"] for clip in bank["clips"]
                       if clip["crc"] == f"{crc('takeoff'):08x}"), ())
        joints = {f"{crc(joint):08x}" for joint in skeleton["names"]}
        missing = sum(track not in joints for track in tracks)
        if missing:
            print(f"vehicle {name} model {model}: AnimationName {animation} takeoff, "
                  f"{missing}/{len(tracks)} tracks have no matching skeleton joint", flush=True)
    return sorted(selected)


def extract_side_swbf2(side, units, shared, manifest=None, *, whole=False):
    """Extract 2005 side classes (soldiers, heroes, starfighters, turrets,
    ship systems), models, skeletons, weapons, cloth, combos, and animation
    banks into PUBLIC/sides/<side>/."""
    from extract import side_archive, weapon_fire_points, write_actor, write_meshes, write_textures
    from zero_spawn_screen import unit_name, weapon_name

    out = PUBLIC / "sides" / side
    out.mkdir(parents=True, exist_ok=True)
    archive_path = side_archive(side)
    data = read_archive(archive_path)
    print(f"side {side} (swbf2, {archive_path.name})...", flush=True)

    selected = list(dict.fromkeys(units or classes_from_manifest(manifest or {}, side)))
    side_sections = zero_swbf2.package_sections(data, selected)
    if whole and selected:
        # Class and model lookup keep the first definition. Give explicit
        # packages precedence over those only a whole-archive read brings.
        side_sections = list(dict.fromkeys([*side_sections, *iter_all_archives(data)]))
    sources = [(data, side_sections)]
    for sdata in shared:
        sources.append((sdata, list(iter_all_archives(sdata))))
    cubes = {}
    models, _, skeletons, textures, _, _, all_classes = _collect_section_resources(sources, cubes=cubes)

    _fix_material_textures((models,), textures)
    selected, via_package = selected_side_classes(data, side_sections, selected, all_classes, whole=whole)

    # Parse cloth, combos, animation banks (zaa_ / zaf_) in this side archive
    cloth_by_model = _model_cloth(data, side_sections)
    combos = {}
    bank_sources = [(data, side_sections)]
    if zero_addon.is_mod_run():
        bank_sources += borrowed_banks(data, side_sections, selected, all_classes)
    animations = zero_swbf2.write_animation_banks(bank_sources, out)
    anim_banks = animations["banks"]
    common_banks = common_bank_names() if zero_addon.is_mod_run() else None
    for sb, se in side_sections:
        for t, b, e in chunks(data, sb, se):
            if t == b"comb":
                parsed_cb = zero_swbf2.parse_combo(data, b, e)
                if parsed_cb and parsed_cb.get("nameHash"):
                    combos.setdefault(parsed_cb["nameHash"], parsed_cb)

    side_strings = {}
    locl = zero_addon.localization(GAME, first=True, side_strings=side_strings)
    vehicle_names = {**locl, **side_strings} if side_strings else locl
    folded_models = {k.lower(): v for k, v in models.items()}
    folded_skeletons = {k.lower(): v for k, v in skeletons.items()}
    folded_bounds = {k.lower(): v for k, v in MODEL_BOUNDS.items()}
    folded_textures = {k.lower(): v for k, v in textures.items()}
    animation_rigs = {k.lower(): v for k, v in animations["skeletons"].items()}

    defs = {}
    carried = []
    used_textures = set()
    non_actor_models = set()
    first_skeleton = None

    missing_classes = []
    unresolved = set()
    held = ({n.lower() for n in zero_swbf2.read_all_classes(data, side_sections)["entc"]}
            if zero_addon.is_mod_run() else None)
    for req_name in selected:
        cls = zero_swbf2.resolve_class("entc", req_name, all_classes)
        if cls is None:
            if req_name.lower() in folded_models:
                # ReadDataFile can request a model-only package for a sky object.
                non_actor_models.add(req_name.lower())
            else:
                missing_classes.append(req_name)
            continue
        # The engine names a mission's classes in lower case; the game's own are spelled so, and
        # a mod's are written so (the game matches them without regard to case).
        cname = cls["name"].lower() if zero_addon.is_mod_run() else cls["name"]
        props = _prop_dict(cls)
        base = cls["engineBase"].lower() if cls["engineBase"] else None
        if base == "soldier" and common_banks is not None:
            kept = without_lost_banks(cls.get("props", ()), common_banks.union(map(str.lower, anim_banks)))
            if len(kept) != len(cls.get("props", ())):
                print(f"soldier {cname}: names an animation bank its missions never load; its usual animations stay")
                cls = {**cls, "props": kept}
                props = _prop_dict(cls)
        model_name = (props.get("GeometryName") or "").lower()
        if model_name and (model_name in (".", "..") or "/" in model_name or "\\" in model_name):
            raise ValueError(f"Invalid model identifier {model_name!r}")
        skel = folded_skeletons.get(model_name)
        if held is not None and lent_without_body(cls, held, skel, _attachment_rig(props, animation_rigs)):
            print(f"side {side}: holds no {req_name}, so the mission loads none from it", flush=True)
            missing_classes.append(req_name)
            continue
        actor = None
        if base in ("soldier", "walkerdroid") and model_name in folded_models and skel:
            models_for, skeletons_for = folded_models, folded_skeletons
            if base == "soldier" and zero_addon.is_mod_run():
                named, parts = _soldier_root_named(skel, folded_models[model_name])
                if named is not skel:
                    models_for = {**folded_models, model_name: parts}
                    skeletons_for = {**folded_skeletons, model_name: named}
            actor = write_actor(models_for, skeletons_for, model_name, out / "actors", swbf2=True)
            if actor:
                zero_reflections.write(out / "actors", model_name, models_for[model_name], cubes)
                used_textures.update(name for p in actor["parts"] for name in material_textures(p))
                if first_skeleton is None:
                    first_skeleton = skel
        elif model_name in folded_models:
            non_actor_models.add(model_name)

        for k in ("OverrideTexture", "OverrideTexture2", "HealthTexture"):
            if props.get(k):
                used_textures.add(props[k])

        package = animations["packages"].get(f"{fnv1a(req_name):08x}", {})
        character_banks = {n: anim_banks[n] for n in package.get("banks", [])}
        attachment_rig = _attachment_rig(props, animation_rigs)
        weapons = []
        for slot in _loadout_swbf2(cls.get("props", ()), soldier=(base == "soldier")):
            chain = _weapon_chain_swbf2(slot["weapon"], all_classes, unresolved)
            if chain:
                w = {**slot, **chain}
                w["displayName"] = weapon_name(locl, w["class"])
                hilts = saber_hilts(w, skel, attachment_rig,
                                    folded_models, folded_skeletons, folded_textures)
                if hilts:
                    w["saberHilts"] = hilts
                edges = bladeless_edges(w, skel, attachment_rig,
                                        folded_skeletons, folded_textures)
                if edges:
                    w["bladelessEdges"] = edges
                bindings = _combo_bindings(w, combos, {**character_banks, **shared_combo_banks(w, anim_banks)},
                                           animations["fps"], props.get("AnimationName"))
                if bindings:
                    w["comboBindings"] = bindings
                weapons.append(w)
                carried.append(w)

        unit_cloth, cloth_meshes = _unit_cloth(cls, model_name, all_classes, cloth_by_model)
        for c in unit_cloth:
            if c.get("texture"):
                used_textures.add(c["texture"])

        combo_ref = next((binding["combo"] for weapon in weapons for binding in weapon.get("comboBindings", [])
                          if binding["combo"] in combos), None)

        sections = vehicle_sections(cls, all_classes)
        owned_vehicle = sections is not None and held is not None and cname in held
        unit_def = {
            "class": cname,
            "base": base,
            "parents": cls.get("parents") or [],
            "displayName": unit_name(vehicle_names if owned_vehicle else locl, cname),
            "model": model_name or None,
            "actor": f"actors/{model_name}.json" if actor else None,
            "weapons": weapons,
            "properties": [[k, v] for k, v in cls.get("props", ())],
        }
        if cname in via_package:
            # The package a mission loads to bring this class (a name of its own).
            unit_def["package"] = via_package[cname]
        if sections is not None:
            unit_def["vehicleSections"] = sections
        model_bounds = folded_bounds.get(model_name, {})
        for field, part in (("bounds", "box"), ("sphere", "sphere")):
            if model_bounds.get(part):
                unit_def[field] = model_bounds[part]
        if unit_cloth:
            unit_def["cloth"] = list(dict.fromkeys(c["name"] for c in unit_cloth))
        if cloth_meshes:
            unit_def["clothMeshes"] = cloth_meshes
        if combo_ref:
            unit_def["combo"] = combo_ref
        explosion_name = props.get("ExplosionName") or props.get("Explosion")
        if explosion_name:
            ecls = zero_swbf2.resolve_class("expc", explosion_name, all_classes)
            if ecls is not None:
                unit_def["explosion"] = {
                    "class": ecls["name"],
                    "base": ecls["engineBase"],
                    "parents": ecls.get("parents") or [],
                    "properties": [[k, v] for k, v in ecls.get("props", ())],
                }
        defs[cname] = unit_def

    from zero_actor_draw import write_addons
    write_addons(defs, folded_models, folded_skeletons, out, used_textures, cubes)

    # Pack held weapon, flying ordnance, and vehicle/starfighter/turret models
    weapon_model_names = set()
    for w in carried:
        for hilt in w.get("saberHilts", ()):
            weapon_model_names.add(hilt["model"])
            used_textures.update(blade["texture"] for blade in hilt["blades"])
        for record in (w, w.get("ordnance") or {}, w.get("secondaryOrdnance") or {}):
            for k in ("GeometryName", "HighResGeometry", "OffhandGeometryName"):
                if record.get(k):
                    record[k] = record[k].lower()
                    if record[k] in folded_models:
                        weapon_model_names.add(record[k])
        for tk in ("IconTexture", "ReticuleTexture", "ScopeTexture", "Texture", "LightSaberTexture"):
            if w.get(tk):
                used_textures.add(w[tk])

    all_pack_models = sorted(weapon_model_names | non_actor_models)
    for name in all_pack_models:
        zero_reflections.mark_surfaces(folded_models.get(name, ()))
    meshes = write_meshes(folded_models, all_pack_models, out, "weapons", swbf2=True) if all_pack_models else {}
    reflection_paths = zero_reflections.write_surfaces(out, meshes.values(), cubes)
    for parts in meshes.values():
        for part in parts:
            used_textures.update(material_textures(part))
    points = weapon_fire_points(carried, folded_skeletons, folded_models)

    # Preserve joint-local rigid parts and model-space skinned parts together.
    # The flight view and parking-height calculation use the same rig.
    craft_models = _craft_rig_models(defs, folded_models, folded_skeletons, anim_banks)
    if craft_models:
        from extract import rig_parts
        from zero_model import bind_bones
        # Keep shared vertices on their own joints, including across flap and gear seams.
        rigged = {m: rig_parts(folded_models[m], folded_skeletons[m], keep_hard_skin=True)
                  for m in craft_models}
        rig_records = write_meshes(rigged, craft_models, out, "craftrigs", local=True, swbf2=True)
        name_only_tracks(defs, rig_records)
        for m, parts in rigged.items():
            for part, record in zip(parts, rig_records.get(m, [])):
                if part.get("bone") is None and part.get("joints"):
                    record["joints"] = part["joints"]
                if part.get("skinJoints"):
                    record["skinJoints"] = part["skinJoints"]
                    record["skinWeights"] = part["skinWeights"]
        for parts in rig_records.values():
            for part in parts:
                used_textures.update(material_textures(part))
        write_text_lf(out / "craftrigs.json", json.dumps({"models": {
            m: {"bones": bind_bones(folded_skeletons[m]), "parts": rig_records.get(m, [])} for m in craft_models}}))

    tex_paths = _write_textures_once(write_textures, textures, used_textures, out / "textures")
    tex_paths.update(reflection_paths)
    parent_problems = _write_classes(out, all_classes)
    # Legacy armies could omit MNAM. Keep the format marker out of the simulation files.
    if (out / "actors").is_dir():
        write_text_lf(out / "actors" / "skin.version", "1\n")
    write_text_lf(out / "units.json", json.dumps({
        "family": "swbf2",
        "side": side,
        "requested": selected,
        "missingClasses": missing_classes,
        "unresolvedParents": parent_problems,
        "unresolvedReferences": [{"weapon": weapon, "class": cls, "property": prop, "name": name}
                                 for weapon, cls, prop, name in sorted(unresolved)],
        "units": defs,
        "textures": tex_paths,
        "skeleton": first_skeleton["names"] if first_skeleton else [],
        "animBanks": sorted(anim_banks.keys()),
    }))
    write_text_lf(out / "weapons.json", json.dumps({"models": meshes, "firePoints": points}))
    for weapon, cls, prop, name in sorted(unresolved):
        print(f"  {side}: weapon {weapon}, {cls}.{prop} references missing class {name}", flush=True)
    if cloth_by_model:
        write_text_lf(out / "cloth.json", json.dumps(cloth_by_model))
    if combos:
        write_text_lf(out / "combos.json", json.dumps(combos))
    print(
        f"  swbf2 side {side}: classes={len(defs)} weapons={len(carried)} "
        f"models={len(meshes)} textures={len(tex_paths)} cloth={sum(len(v) for v in cloth_by_model.values())} "
        f"combos={len(combos)} anim_banks={len(anim_banks)}",
        flush=True,
    )
    return first_skeleton, set(), None


def extract_common_swbf2(shared):
    """Extract 2005 shared data (common.lvl, core.lvl, ingame.lvl): fonts,
    localization strings, shared cloth, animation bank index, and textures."""
    from extract import write_textures
    from zero_language import text as text_language
    from zero_locl import localization

    out = PUBLIC / "common"
    out.mkdir(parents=True, exist_ok=True)
    core_path = resolve(GAME, "core.lvl")
    core_data = read_archive(core_path) if core_path.exists() else b""
    fonts, pages = collect_fonts(core_data) if core_data else ({}, {})
    fonts = normalize_hud_font_keys(fonts)
    textures = dict(pages)
    wanted = set(pages.keys())

    animations = zero_swbf2.write_animation_banks([(d, iter_all_archives(d)) for d in shared], out)
    anim_banks = {name: {"clipCount": bank["clipCount"]} for name, bank in animations["banks"].items()}
    anim_skeletons = animations["skeletons"]
    cloth_by_model = {}
    for sdata in shared:
        sections = list(iter_all_archives(sdata))
        collect_textures(sdata, textures, sections=sections, decodable=SWBF2_DECODABLE)
        for sb, se in sections:
            for t, b, e in chunks(sdata, sb, se):
                if t == b"CLTH":
                    parsed_c = zero_swbf2.parse_cloth(sdata, b, e)
                    if parsed_c:
                        wanted.add(parsed_c["texture"])
                        cloth_by_model.setdefault(parsed_c["model"].lower(), []).append(parsed_c)
    if "lightsabreglow" in textures:
        wanted.add("lightsabreglow")

    # Keep decoded font atlases intact even if a shared archive carries a same-named texture.
    page_lower = {name.lower() for name in pages}
    for key in [k for k in textures if k.lower() in page_lower and k not in pages]:
        del textures[key]
    textures.update(pages)
    tex_paths = _write_textures_once(write_textures, textures, wanted, out / "textures")
    if core_data:
        font_problems = incomplete_hud_fonts(fonts, tex_paths)
        if font_problems:
            print(f"  swbf2 common: font catalog warning: {', '.join(font_problems)}", flush=True)
    language = text_language(core_data, GAME, family="swbf2")
    write_text_lf(out / "common.json", json.dumps({
        "family": "swbf2",
        "fontCatalogVersion": 1,
        "fonts": fonts,
        "language": language,
        "strings": {f"{h:08x}": v for h, v in localization(core_data, language, first=True).items()},
        "textures": tex_paths,
        "animBanks": anim_banks,
        "animSkeletons": sorted(anim_skeletons.keys()),
    }))
    if cloth_by_model:
        write_text_lf(out / "cloth.json", json.dumps(cloth_by_model))
    # The sun each map draws in its sky, from the maps' own archives.
    from zero_sun import write_suns
    write_suns(GAME, PUBLIC)
    print(f"  swbf2 common: fonts={len(fonts)} anim_banks={len(anim_banks)} zaf={len(anim_skeletons)} cloth={sum(len(v) for v in cloth_by_model.values())}", flush=True)


def piece_models(units):
    """The models (ChunkGeometryName, lower case) a side's units come apart in and their death
    explosions throw, from a prepared units.json's classes."""
    names = set()
    for d in (units or {}).values():
        for k, v in [*(d.get("properties") or ()), *((d.get("explosion") or {}).get("properties") or ())]:
            if k.lower() == "chunkgeometryname" and isinstance(v, str) and v.split():
                names.add(v.split()[0].lower())
    return names


def pickup_models(units, classes):
    """The models (GeometryName, lower case) of the power-ups a side's soldiers drop at their death
    (DropItemClass), from a prepared units.json's classes and the side's class tables (classes.json)."""
    table = {name.lower(): entry for name, entry in ((classes or {}).get("entc") or {}).items()}
    names = set()
    for d in (units or {}).values():
        for k, v in d.get("properties") or ():
            if k.lower() != "dropitemclass" or not isinstance(v, str):
                continue
            current, geometry, seen = v.strip().lower(), None, set()
            while current in table and current not in seen and geometry is None:
                seen.add(current)
                entry = table[current]
                found = [value for key, value in entry.get("properties") or () if key.lower() == "geometryname"]
                geometry = found[-1] if found else None
                current = str(entry.get("base") or "").lower()
            if isinstance(geometry, str) and geometry.split():
                names.add(geometry.split()[0].lower())
    return names


def extract_pieces_swbf2(side, shared):
    """The pieces a side's droids, droidekas and hulls come apart in, and the ones their death
    explosions throw, with the textures the side's folder lacks, into PUBLIC/pieces/<side>/ (chunks.json last, written
    even when the side has none). Presentation only and outside the side's own folder: a copy
    prepared before the pieces existed gets them without preparing its side again. Reads the
    prepared side's units.json for its classes. The models of the power-ups its soldiers drop
    (pickup_models, from its classes.json) are in the same pack, and pickups.json, written after
    chunks.json, names them: a pack built before they were has no pickups.json and is built again."""
    from extract import side_archive, write_meshes, write_textures

    units_file = json.loads((PUBLIC / "sides" / side / "units.json").read_text(encoding="utf-8"))
    classes_path = PUBLIC / "sides" / side / "classes.json"
    classes = json.loads(classes_path.read_text(encoding="utf-8")) if classes_path.exists() else {}
    pickups = pickup_models(units_file.get("units"), classes)
    wanted = piece_models(units_file.get("units")) | pickups
    out = PUBLIC / "pieces" / side
    out.mkdir(parents=True, exist_ok=True)
    records, tex_paths = {}, {}
    if wanted:
        data = read_archive(side_archive(side))
        selected = [n for n in units_file.get("requested") or () if isinstance(n, str)]
        sources = [(data, zero_swbf2.package_sections(data, selected))]
        sources += [(sdata, list(iter_all_archives(sdata))) for sdata in shared]
        models, skeletons, textures, cubes = {}, {}, {}, {}
        for sdata, sections in sources:
            collect_models(sdata, models, skeletons, sections=sections, swbf2=True)
            collect_textures(sdata, textures, sections=sections, decodable=SWBF2_DECODABLE, cubes=cubes)
        _fix_material_textures((models,), textures)
        folded = {k.lower(): v for k, v in models.items()}
        names = sorted(n for n in wanted if n in folded)
        if names:
            for model in names:
                zero_reflections.mark_surfaces(folded[model])
            records = write_meshes(folded, names, out, "chunks", swbf2=True)
            # Only the textures the side's own folder lacks: the game finds the rest there.
            side_has = {name.lower() for name in units_file.get("textures") or {}}
            used = {name for parts in records.values() for part in parts for name in material_textures(part)
                    if name.lower() not in side_has}
            tex_paths = _write_textures_once(write_textures, textures, used, out / "textures")
            tex_paths.update(zero_reflections.write_surfaces(out, records.values(), cubes))
    write_text_lf(out / "chunks.json", json.dumps({"models": records, "textures": tex_paths}))
    write_text_lf(out / "pickups.json", json.dumps({"models": sorted(n for n in pickups if n in records)}))
    print(f"  swbf2 pieces {side}: models={len(records)} textures={len(tex_paths)} "
          f"pickups={sum(n in records for n in pickups)}", flush=True)


def extract_energy_swbf2(name, shared):
    """The pulse values of a map's energy materials (the game pulses their colour between a floor
    brightness and full at a speed, both bytes of the material), into PUBLIC/energy/<name>.json,
    one row per (texture, material flags) as the map's world meshes and prop segments name them.
    Presentation only and outside the map's folder: a copy prepared before it existed gets it
    without preparing the map again; written even when the map has none (it marks the step done)."""
    import zero_model
    from extract import map_archive

    data = read_archive(map_archive(name))
    sources = [(data, list(iter_all_archives(data)))]
    sources.extend((d, list(iter_all_archives(d))) for d in shared)
    models = {}
    zero_model.KEEP_ENERGY_PARAMS = True
    try:
        for sdata, sections in sources:
            collect_models(sdata, models, {}, sections=sections, swbf2=True)
    finally:
        zero_model.KEEP_ENERGY_PARAMS = False
    _write_energy(name, models)


def _write_energy(name, *model_sets):
    # Consume the temporary parameter field before serializing map materials.
    rows = {}
    for models in model_sets:
        for model in sorted(models, key=str.lower):
            for part in models[model]:
                material = part.get("material") or {}
                params, texture = material.pop("energy", None), part.get("texture")
                if params and texture:
                    rows.setdefault((texture.lower(), material.get("swbf2Flags", 0)), params)
    out = PUBLIC / "energy"
    out.mkdir(parents=True, exist_ok=True)
    table = [{"texture": t, "flags": f, "floor": p[0], "speed": p[1]} for (t, f), p in sorted(rows.items())]
    write_text_lf(out / f"{name}.json", json.dumps({"version": 1, "materials": table}))
    print(f"  swbf2 energy {name}: materials={len(table)}", flush=True)


def run_extraction(args):
    from extract import shared_archives, side_archive
    from ktx2 import encode_optional
    from zero_paths import shared_lock

    only = "map" if args.skip_shared else args.only
    manifests = [zero_family.preparation_manifest(json.loads(path.read_text(encoding="utf-8")))
                 for path in args.manifest or ()]
    # The haze and the domes read the world alone: no mission record is needed for them.
    if not manifests and only not in ("side", "common", "haze", "domes") and args.map in OPENING_MISSIONS:
        if zero_family.script_tool() or not args.side:
            manifests = [opening_manifest(args.map)]
    manifest = manifests[0] if manifests else None
    assets = merged_assets(manifests, args.map)
    sides = args.side or list(assets["sides"])

    def own_sides(mission):
        # A mission's sound comes from the armies it loads itself.
        return args.side or list(mission_assets(mission, args.map)["sides"]) if len(manifests) > 1 else sides
    if only == "audio":
        for manifest in manifests or [None]:
            write_mission_audio(args.map, manifest, own_sides(manifest))
        return 0

    shared = shared_archives()
    if only == "water":
        extract_water_swbf2(args.map, shared)
        encode_optional([PUBLIC / "water" / args.map])
        return 0
    if only == "attached":
        extract_attached_swbf2(args.map, shared)
        encode_optional([PUBLIC / "attached" / args.map])
        return 0
    if only == "haze":
        extract_haze_swbf2(args.map, shared)
        encode_optional([PUBLIC / "haze" / args.map])
        return 0
    if only == "domes":
        extract_domes_swbf2(args.map, shared)
        return 0
    if only in (None, "side"):
        # Armies can borrow assets from their parents. Maps use only the
        # packages their missions requested, even in a combined run.
        side_shared = shared + _parent_archives()
        for side in sides or (["rep"] if only == "side" else []):
            if not side_archive(side).is_file():
                raise FileNotFoundError(side_archive(side))
            with shared_lock(f"side-{side}"):
                requested = args.unit or list(dict.fromkeys(
                    name for m in manifests or [{}] for name in classes_from_manifest(m, side)))
                previous = PUBLIC / "sides" / side / "units.json"
                if only is None and requested and previous.exists():
                    requested = list(dict.fromkeys([*json.loads(previous.read_text(encoding="utf-8")).get("requested", []), *requested]))
                extract_side_swbf2(side, requested, side_shared, manifest=manifest, whole=args.whole_side)
                encode_optional([PUBLIC / "sides" / side])
    if only == "energy":
        extract_energy_swbf2(args.map, shared)
        return 0
    if only == "pieces":
        for side in sides:
            extract_pieces_swbf2(side, shared + _parent_archives())
            encode_optional([PUBLIC / "pieces" / side])
        return 0
    if only in (None, "map"):
        scenery = getattr(args, "with_scenery", False)
        extract_map_swbf2(args.map, shared, sides, sky_sub=args.sky_sub, manifests=manifests, with_scenery=scenery)
        folders = ["maps", "water", "attached", "haze"] if scenery else ["maps"]
        encode_optional([PUBLIC / folder / args.map for folder in folders])
        for manifest in manifests:
            if mission_assets(manifest, args.map)["sound"]:
                from zero_sound import addon_audio
                with addon_audio(PUBLIC, args.map, manifest["script"], (zero_addon.mod_world(args.map) or {}).get("addOn")):
                    write_mission_audio(args.map, manifest, own_sides(manifest))
    if only in (None, "common"):
        with shared_lock("common"):
            extract_common_swbf2(shared + _parent_archives())
            encode_optional([PUBLIC / "common"])
    return 0


def standalone_water(data):
    """The water of a world whose terrain chunk holds a water layer but no terrain grid (Jabba's
    Palace's cistern, Kamino's sea, the Death Star's pool), or None. The map step reads a world's
    water only beside its terrain, so these come from here, into their own folder."""
    base = zero_swbf2.world_sections(data, "", keep_unnamed=True)["base"]
    if base is None:
        return None
    for t, b, e in chunks(data, *base["range"]):
        if t == b"tern":
            if parse_terrain(data, b, e) is not None:
                return None
            return parse_water(data, b, e, configs(data, b"fx__"))
    return None


def extract_water_swbf2(name, shared):
    """water/<name>/water.json: the water a map's own record lacks (standalone_water) with the
    textures it names, written last so it marks the step done; `{"water": null}` when there is none."""
    from extract import map_archive

    data = read_archive(map_archive(name))
    water = standalone_water(data)
    textures = {}
    if water:
        for source in [data, *shared]:
            collect_textures(source, textures, decodable=SWBF2_DECODABLE)
    _write_water(name, water, textures)


def _write_water(name, water, textures):
    from extract import write_textures

    out = PUBLIC / "water" / name
    out.mkdir(parents=True, exist_ok=True)
    record = {"water": water}
    if water:
        record["textures"] = _write_textures_once(write_textures, textures, water_textures(water), out / "textures")
        print(f"water {name}: {len(water['cells'])} cells at {water['height']:g}, "
              f"{len(record['textures'])} textures", flush=True)
    write_text_lf(out / "water.json", json.dumps(record, sort_keys=True, separators=(",", ":")))


def _scenery_sources(name, shared, cubes=None):
    """Standalone drawing steps. The combined mod step already has these resources."""
    from extract import map_archive

    data = read_archive(map_archive(name))
    ws = zero_swbf2.world_sections(data, name, keep_unnamed=True)
    map_ranges = [sec["range"] for sec in [ws["base"], *ws["layers"].values()] if sec is not None]
    sources = [(data, map_ranges)]
    sources += [(sdata, list(iter_all_archives(sdata))) for sdata in shared]
    models, _, skeletons, textures, _, _, classes = _collect_section_resources(sources, cubes=cubes)
    _fix_material_textures((models,), textures)
    classes_by_lower = {}
    for class_id in classes["entc"]:
        resolved = zero_swbf2.resolve_class("entc", class_id, classes)
        classes_by_lower[class_id] = {**resolved, "base": resolved["engineBase"]}
    folded_models = {k.lower(): v for k, v in models.items()}
    skeletons_by_lower = {k.lower(): v for k, v in skeletons.items()}

    records = []
    for layer, sec in [(None, ws["base"]), *sorted(ws["layers"].items())]:
        for _, wb, we in (sec or {}).get("worlds", ()):
            records.extend((layer, rec) for rec in instance_records(data, wb, we, zero_swbf2.property_name))
    return data, records, classes_by_lower, skeletons_by_lower, folded_models, textures


def extract_attached_swbf2(name, shared):
    cubes = {}
    _, records, classes, skeletons, models, textures = _scenery_sources(name, shared, cubes)
    map_json_path = PUBLIC / "maps" / name / "map.json"
    try:
        map_has = {k.lower() for k in json.loads(map_json_path.read_text(encoding="utf-8")).get("textures") or {}}
    except (OSError, ValueError):
        map_has = set()
    _write_attached(name, records, classes, skeletons, models, textures, map_has, cubes)


def _write_attached(name, records, classes_by_lower, skeletons_by_lower, folded_models, textures, map_has, cubes):
    """Drawing-only geometry hung on placed props via AttachOdf, with skeletons, skinning
    attributes and any textures the map folder lacks. Write props.json last."""
    from extract import write_meshes, write_textures

    out = PUBLIC / "attached" / name
    out.mkdir(parents=True, exist_ok=True)
    attached_records = ((layer, rec) for layer, parent in records
                        for rec in _placed_attachments([parent], classes_by_lower, skeletons_by_lower, folded_models))
    instances = []
    live_model_names = set()
    for layer, rec in attached_records:
        cls = classes_by_lower.get(rec["class"].lower(), {})
        geom = str(_prop(cls, "GeometryName", rec["class"])).lower()
        mname = geom if geom in folded_models else rec["class"].lower()
        if mname not in folded_models:
            continue
        live_model_names.add(mname)
        matrix = mat4(rec["xfrm"])
        props_pairs = [[zero_swbf2.ODF_SPELLINGS.get(k.lower(), k), v] for k, v in cls.get("props", ())]
        inst = {
            "name": "",
            "class": rec["class"],
            "base": (cls.get("base") or "prop").lower(),
            "model": mname,
            "matrix": matrix,
            "position": [round(matrix[12], 4), round(matrix[13], 4), round(matrix[14], 4)],
            "properties": props_pairs,
        }
        if layer is not None:
            inst["layer"] = layer
        instances.append(inst)

    live_model_names = sorted(live_model_names)
    prop_mesh_records, prop_attributes, tex_paths = {}, {"skeletons": {}}, {}
    if live_model_names:
        live_models = {mname: folded_models[mname] for mname in live_model_names}
        for parts in live_models.values():
            zero_reflections.mark_surfaces(parts)
        wanted_tex = {
            name
            for parts in live_models.values()
            for part in parts
            for name in material_textures(part)
            if name.lower() not in map_has
        }
        prop_mesh_records = write_meshes(live_models, live_model_names, out, "props", swbf2=True)
        prop_attributes = _write_prop_attributes(live_models, prop_mesh_records, skeletons_by_lower, out)
        tex_paths = _write_textures_once(write_textures, textures, wanted_tex, out / "textures")
        tex_paths.update(zero_reflections.write_surfaces(out, prop_mesh_records.values(), cubes))
    write_text_lf(out / "props.json", json.dumps({
        "family": "swbf2",
        "models": prop_mesh_records,
        **prop_attributes,
        "textures": tex_paths,
        "instances": instances,
    }))
    print(f"  swbf2 attached {name}: instances={len(instances)} models={len(prop_mesh_records)} "
          f"textures={len(tex_paths)}", flush=True)


# The name hash of the sky's height fog range (SkyInfo), which the shared name table lacks.
HEIGHT_FOG_KEY = "d6c706f2"


def haze_swbf2(data, records, classes_by_lower):
    """A 2005 world's haze in the 2004 world's form (zero_atmosphere): the fx config's FogCloud band
    and the dusteffect objects placed, each copy with the layer it is placed in (None: the base
    world). `records` is [(layer, record)]; a class's settings are read without regard to case,
    as the 2005 game hashes them."""
    from zero_atmosphere import DUST, dust_class, fog_cloud

    spelled = {key.lower(): key for key in DUST}
    kinds, instances = {}, []
    for layer, record in records:
        cls = classes_by_lower.get(record["class"].lower())
        if not cls or (cls.get("base") or "").lower() != "dusteffect":
            continue
        kind = record["class"].lower()
        if kind not in kinds:
            kinds[kind] = dust_class({"props": [(spelled.get(str(k).lower(), k), v) for k, v in cls.get("props", ())]})
        if kinds[kind]["count"]:
            placed = {"class": kind, "position": [float(c) for c in record["xfrm"][9:12]]}
            if layer is not None:
                placed["layer"] = layer
            instances.append(placed)
    used = {i["class"] for i in instances}
    dust = {"classes": {k: v for k, v in sorted(kinds.items()) if k in used}, "instances": instances} if instances else None
    found = {"fogCloud": fog_cloud(configs(data, b"fx__")), "dust": dust}
    return found if any(found.values()) else None


def extract_haze_swbf2(name, shared):
    """haze/<name>/haze.json: the map's haze (the FogCloud band and the placed dust, mist and cloud
    objects) with the textures it names, drawing only. Written outside maps/<name>/ so the battle's
    files and the content fingerprint stay as prepared; haze.json is written last and marks the
    step done (`{"atmosphere": null}` on a map with no haze)."""
    data, records, classes, _, _, textures = _scenery_sources(name, shared)
    _write_haze(name, data, records, classes, textures)


def _write_haze(name, data, records, classes_by_lower, textures):
    from extract import write_textures
    from zero_atmosphere import atmosphere_textures

    out = PUBLIC / "haze" / name
    out.mkdir(parents=True, exist_ok=True)
    atmosphere = haze_swbf2(data, records, classes_by_lower)
    record = {"atmosphere": atmosphere}
    # The sky's second fog range (a setting the shared name table does not name): fog by height, two
    # heights, clear above the higher and full below the lower, in the sky's FogColor; the game fogs every
    # world vertex by the thicker of it and the distance fog. Dagobah and Mustafar set it.
    sky_info = [entry for config in configs(data, b"sky_") for entry in section(config, "SkyInfo")]
    height_fog = value(sky_info, HEIGHT_FOG_KEY)
    if height_fog and len(height_fog) >= 2 and all(isinstance(v, float) for v in height_fog[:2]):
        record["fogHeight"] = [float(height_fog[0]), float(height_fog[1])]
    if atmosphere:
        record["textures"] = _write_textures_once(write_textures, textures, atmosphere_textures(atmosphere), out / "textures")
    dust = (atmosphere or {}).get("dust") or {}
    print(f"  swbf2 haze {name}: fog band={bool((atmosphere or {}).get('fogCloud'))} "
          f"dust classes={len(dust.get('classes') or {})} placed={len(dust.get('instances') or [])} "
          f"textures={len(record.get('textures') or {})} height fog={record.get('fogHeight')}", flush=True)
    write_text_lf(out / "haze.json", json.dumps(record, sort_keys=True, separators=(",", ":")))


def extract_domes_swbf2(name, shared):
    """domes/<name>/colors.json for a map prepared already: only the models its sky names are read."""
    import zero_model
    from extract import dome_models, map_archive

    data = read_archive(map_archive(name))
    record = json.loads((PUBLIC / "maps" / name / "map.json").read_text(encoding="utf-8"))
    planet = next((m["sky"] for m in (record.get("missions") or {}).values() if m.get("sky")), None)
    sky_bytes, sky_range, _ = _load_sky_subarchive(name, planet)
    base = zero_swbf2.world_sections(data, name, keep_unnamed=True)["base"]
    _, _, dome_info = _sky_sections(data, base["range"], sky_bytes, sky_range)
    missing = {model.lower() for model, _ in dome_models(dome_info) if model}
    models = {}
    sources = [(data, list(iter_all_archives(data))), *([(sky_bytes, [sky_range])] if sky_range else ()),
               *((d, list(iter_all_archives(d))) for d in shared)]
    for source, spans in sources:
        for start, end in spans if missing else ():
            for t, b, e in chunks(source, start, end):
                model = next((source[x:y].split(b"\0")[0].decode("latin-1").lower()
                              for n, x, y in chunks(source, b, e) if n == b"NAME"), "") if t == b"modl" else ""
                parsed = zero_model.parse_model(source, b, e, {}, swbf2=True) if model in missing else None
                if parsed is not None:
                    models[model] = parsed[1]
                    missing.discard(model)
    _write_domes(name, dome_info, models)


def _write_domes(name, dome_info, folded_models):
    """domes/<name>/colors.json: the vertex colours of the map's sky models, one entry per sky mesh in map.json's
    order, as rgba bytes, or null for a mesh with none or all white. Drawing only, and written outside
    maps/<name>/ so the battle's files and the content fingerprint stay as prepared."""
    from extract import dome_models

    rows = []
    for model, _ in dome_models(dome_info):
        for part in folded_models.get((model or "").lower()) or ():
            if part["indices"]:
                # When a model carries both streams the world reader puts baked light in
                # colors and keeps the vertex tint separately. The sky uses the tint.
                tint = part.get("tints") or (part.get("colors") if part.get("colorKind") == "tint" else ())
                row = [min(255, max(0, int(c * 255 + 0.5))) for color in tint or () for c in color]
                rows.append(row if any(c != 255 for c in row) else None)
    out = PUBLIC / "domes" / name
    out.mkdir(parents=True, exist_ok=True)
    print(f"  swbf2 domes {name}: meshes={len(rows)} colored={sum(row is not None for row in rows)}", flush=True)
    write_text_lf(out / "colors.json", json.dumps({"meshes": rows}, separators=(",", ":")))


def write_mission_audio(map_id, manifest, sides):
    from extract import map_archive, side_archive
    from zero_sound import write_audio
    import zero_sound2

    if not manifest or not manifest.get("script"):
        raise ValueError("A recorded mission is required for audio")
    calls = [(c["name"], c["args"]) for c in manifest["calls"]]
    data = read_archive(map_archive(map_id))
    assets = mission_assets(manifest, map_id)
    groups = zero_swbf2.world_sections(data, map_id, assets["layers"], keep_unnamed=True)
    active = [groups["base"], *zero_swbf2.requested_layers(groups["layers"], assets["layers"], map_id)]
    world_spans = [(b, e) for group in active for _, b, e in group["worlds"]]
    armies = [read_archive(side_archive(side)) for side in sides]
    ingame_path = resolve(GAME, "ingame.lvl")
    ingame = read_archive(ingame_path)
    sources = [(data, [group["range"] for group in active])]
    sources.extend((army, zero_swbf2.package_sections(army, assets["sides"].get(side, [])))
                   for side, army in zip(sides, armies))
    sources.append((ingame, list(iter_all_archives(ingame))))
    for path in zero_family.profile("swbf2").shared_archive_paths(GAME):
        if path != ingame_path:
            sources.append((read_archive(path), ()))
    # A pack can supply several maps whose names differ from their add-on.
    # Resolve dc: sound banks against the mission's owner before any other pack.
    owner = (zero_addon.mod_world(map_id) or {}).get("addOn") or map_id
    addon_root = next((a.root for a in zero_addon.mod_add_ons() if a.name == owner.lower()), None)
    base = os.environ.get("BFE_BASE_CONTENT", "").strip()
    result = write_audio(map_id, manifest["script"], calls, sides, data, armies, ingame,
                         root=addon_root,
                         class_sections=sources, world_spans=world_spans, mission_reader=zero_sound2.mission_audio,
                         config_reader=zero_sound2.config_objects,
                         class_reader=lambda *read: zero_sound2.class_sounds(*read, memo=CLASSES),
                         own_record=True, library=Path(base) / "audio" if base else None)
    if result is None:
        raise ValueError(f"{map_id}: could not extract the mission's sound bank {', '.join(assets['sound'])}")
