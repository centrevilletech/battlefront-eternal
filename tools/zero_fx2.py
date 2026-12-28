"""Prepare the visual effect library selected by a Battlefront II mission."""

from collections import Counter, defaultdict
import json
import math
from pathlib import Path
import re
import struct
import sys
import tempfile
from contextlib import contextmanager

from ucfb import align4, child, chunks, iter_all_archives, named_subarchives, node_name, u32
from xform import IDENTITY, mat4, mul
from zero_config import parse
import zero_dome_fx
from zero_environment import MAX_ATTACHED
from zero_family import SWBF2, profile
from zero_fx import NAMES, emitters, textures as emitter_assets
from zero_hash import fnv1a
from zero_mission2 import mission_assets
from zero_model import lod_name, material_textures, parse_model, parse_skeleton
from zero_paths import child as game_path, read_archive
from zero_scripts2 import write_if_changed
from zero_swbf2 import class_catalog, package_sections, property_name, resolve_class
from zero_texture import collect_textures, write_png, SWBF2_DECODABLE
from zero_vehicle import FX_KEYS
from zero_weapons import effective
from zero_world import instance_records

# Additional format vocabulary also documented by swbf-unmunge (MIT).
EXTRA = """LightBeam Length InitialWidth FinalWidth FlareIntensity FadeFactor FadeLength
BeamIntensity DrawDistance EntityLight ConeLength FlickerType OmniRadius ShadowCaster ProjectedTexture
BlurValue BlurRes Looping ViewAngleFactor ScrollRate""".split()
CONFIG_NAMES = {**NAMES, **{fnv1a(key): key for key in EXTRA}}
DUST_FIELDS = """SpawnDistance MaxRandomSideOffset CenterDeadZoneRadius MinParticleScale MaxParticleScale
SpawnDelay ReferenceSpeed DustParticleSpeed SpeedParticleMinLength SpeedParticleMaxLength
ParticleLengthMinSpeed ParticleLengthMaxSpeed""".split()
# A world's bloom (its Effect("HDR")) and the values the game gives a field
# the world leaves out.
HDR_FIELDS = {"DownSizeFactor": 0.25, "NumBloomPasses": 5, "MaxTotalWeight": 1.2, "GlowThreshold": 0.5, "GlowFactor": 1.0}
SHADOW_DEFAULT_INTENSITY = 0.5
CONFIG_NAMES.update({fnv1a(key): key for key in ["Effect", "Enable", "Intensity", *DUST_FIELDS, *HDR_FIELDS]})
PACK_VERSION = 13
# The first joint repair wrote True. Only missions reporting a potentially
# recoverable socket need to run this part of preparation again.
MOUNT_JOINTS_VERSION = 2
NUMBERED_DAMAGE = re.compile(r"hp_damage([0-9]+)")
# Every bolt and beam draws its glow with this shared texture, which the game keeps beside its other
# effect textures and no class names.
GLOW_TEXTURE = "lightglow"
GLOW_ROUND_BASES = ("bolt", "laser", "bullet", "fatray", "beam")
MAX_EFFECT_DEPTH = 32
PARTICLE_LIMIT = 4096
FLASH_FIELDS = ("MuzzleFlash", "FlashRadius", "FlashLength", "FlashColor",
                "FlashLightColor", "FlashLightRadius", "FlashLightDuration")
# The soldier's default glows live in the shared effects archive. Stock
# soldiers inherit them from the engine and never name them in their ODFs.
# The officer's PlayEffectOnOwner is a separate, one-shot effect.
BUFF_EFFECTS = {"BuffOffenseEffect": "com_sfx_buffed_offense",
                "BuffDefenseEffect": "com_sfx_buffed_defense",
                "BuffHealthEffect": "com_sfx_buffed_regen",
                "DebuffEffect": "com_sfx_buffed_poison"}
ODF_NAMES = {f"{fnv1a(key):08x}": key
             for key in (*FX_KEYS, *FLASH_FIELDS, *BUFF_EFFECTS, "Discharge", "AddParticleEffect", "ExplosionCritical",
                         "ExplosionBreak", "ChildAsteroid")}
# MuzzleFlash selects a shared mesh preset (handled by FLASH_FIELDS) and
# Discharge is an unused legacy field; keeping both in ODF_NAMES stops them
# from falling through to the raw-hash fallback in bindings().
# A guided rocket names a second explosion under ExplosionCritical (e04f08c1);
# with its name the walk follows it to that explosion's effects.
EFFECT_FIELDS = set("""
MuzzleFlashEffect TrailEffect OrdnanceEffect ImpactEffect ImpactEffectTerrain
ImpactEffectSoft ImpactEffectRigid ImpactEffectStatic ImpactEffectWater ImpactEffectShield Effect WaterEffect
HitEffect AddHitEffect DeflectEffect ChargeUpEffect LightningEffect PlayEffectOnOwner PlayEffectOnOwnerAimer
SmolderEffect ThrustEffect ContrailEffect JetEffect DamageEffect DeathEffect DeathDustEffect ChunkSmokeEffect
ChunkTrailEffect ChunkTerrainEffect AttachEffect AddParticleEffect ShieldEffect StompEffect WakeEffect
WaterSplashEffect WakeWaterSplashEffect DestructChargeEffect
""".split())


def skip_resource(skipped, name, reason):
    skipped.append({"resource": name, "reason": reason})
    print(f"Skipping effect resource {name}: {reason}", file=sys.stderr, flush=True)


@contextmanager
def resource(skipped, name):
    """An invalid cosmetic resource leaves the rest of the mission available."""
    try:
        yield
    except (ValueError, TypeError, IndexError, KeyError, AttributeError, ArithmeticError, RecursionError, struct.error) as exc:
        skip_resource(skipped, name, f"{type(exc).__name__}: {exc}")


def finite(value):
    n = float(value)
    if not math.isfinite(n):
        raise ValueError(f"non-finite number {value}")
    return n


# One number as C's scanf %f takes it: leading white space skipped, then the longest decimal number.
SCANNED_NUMBER = re.compile(r"\s*([+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?)")


def scanned_numbers(text, count):
    """The first `count` numbers of `text` as the game reads an attachment offset ("%f %f %f"): each
    number ends where its digits do, so "-3.0961-3.2369 -2.2966" (an Imperial TIE fighter's contrail,
    two numbers run together) is three numbers. Raises ValueError when fewer than `count` are there."""
    numbers, pos = [], 0
    while len(numbers) < count:
        match = SCANNED_NUMBER.match(text, pos)
        if not match:
            raise ValueError(f"needs {count} numbers: {text!r}")
        numbers.append(finite(match[1]))
        pos = match.end()
    return numbers


def read_config(data, start, end):
    """Check the bounds of each scope before the shared config reader enters it."""
    pending = [(start, end, 0)]
    while pending:
        pos, limit, depth = pending.pop()
        if depth > MAX_EFFECT_DEPTH:
            raise ValueError(f"effect scope nesting exceeds {MAX_EFFECT_DEPTH}")
        while pos < limit:
            tag = data[pos:pos + 4]
            if tag == b"\0\0\0\0" and pos + 4 <= limit:
                pos += 4
                continue
            body = pos + 8
            if body > limit or not all(32 <= c < 127 for c in tag):
                raise ValueError("truncated or invalid chunk header inside effect scope")
            stop = body + u32(data, pos + 4)
            if stop > limit:
                raise ValueError(f"truncated {tag.decode()} chunk inside effect scope")
            if tag == b"SCOP":
                pending.append((body, stop, depth + 1))
            elif tag == b"DATA":
                if stop - body < 5:
                    raise ValueError("truncated DATA header")
                count = data[body + 4]
                if body + 5 + 4 * count > stop:
                    raise ValueError(f"DATA value count {count} exceeds its chunk")
            pos = align4(stop)
    return parse(data, start, end, CONFIG_NAMES)


# Preparations before the emitters and the other fields were checked apart refused a whole effect when only
# its other fields nested too deep; a pack naming that reason is prepared again.
OLD_DEPTH_REASON = "prepared effect nesting exceeds"


def check_record_depth(record, what="prepared emitter nesting"):
    """Record roots sit two levels below the pack root in the native JSON reader."""
    pending = [(record, 0)]
    while pending:
        value, depth = pending.pop()
        if isinstance(value, (dict, list, tuple)):
            if depth >= MAX_EFFECT_DEPTH:
                raise ValueError(f"{what} exceeds {MAX_EFFECT_DEPTH}")
            children = value.values() if isinstance(value, dict) else value
            pending.extend((child, depth + 1) for child in children)


def validate_config(tree):
    numeric = {"BurstCount", "BurstDelay", "StartDelay", "MaxParticles", "Lifetime",
               "BlurValue", "BlurRes", "TimePerFrame", "FrameSize", "TotalFrames",
               "Length", "InitialWidth", "FinalWidth", "BeamIntensity", "FlareIntensity"}
    pending = [tree]
    while pending:
        for key, values, children in pending.pop():
            if key in numeric and (not values or any(not isinstance(n, (float, int)) for n in values)):
                raise ValueError(f"{key} requires numeric values")
            if any(isinstance(n, float) and not math.isfinite(n) for n in values):
                raise ValueError(f"{key} contains a non-finite number")
            if children:
                pending.append(children)


def checked_fields(fields, strings, vectors=()):
    for key, value in fields.items():
        if key in strings:
            if not isinstance(value, str) or not value:
                raise ValueError(f"{key} needs a name")
        elif key in vectors:
            if not isinstance(value, list) or not value:
                raise ValueError(f"{key} needs numeric components")
            for n in value:
                finite(n)
        else:
            finite(value)
    return fields


def identifier(name):
    if not isinstance(name, str) or not re.fullmatch(r"[a-zA-Z0-9_-]+", name):
        raise ValueError(f"Invalid effect package identifier {name!r}")
    return name


# The archives and class tables one run has read: a run prepares every mission of a map (__main__), and
# its missions read the same archives.
ARCHIVES = {}
CLASSES = {}


def archive(path):
    if path not in ARCHIVES:
        ARCHIVES[path] = read_archive(path)
    return ARCHIVES[path]


def extra_worlds(map_id, manifest):
    """The other worlds a mod's mission reads beside its map's own (tools/zero_addon.py mod_worlds), in the
    plan's order: [(source key, archive, layer names asked)]."""
    import zero_addon
    from zero_mission2 import world_reads
    planned = zero_addon.mod_world(map_id)
    if not planned or not manifest:
        return []
    reads = dict(world_reads(manifest, planned.get("addOn")))
    return [(f"+{world['read']}", Path(world["path"]), reads[world["read"]])
            for world in planned["worlds"][1:] if world["read"] in reads]


def sources(game, map_id, assets, manifest=None):
    """The archives a mission's effects come from: the map's world first, then the other worlds a mod's mission
    reads beside it (extra_worlds), its armies, its space sky and the shared archives."""
    import zero_addon
    family = profile(SWBF2)
    paths = [(family.map_relpath(map_id), assets["layers"])]
    planned = zero_addon.mod_world(map_id)
    extra = {}
    for rel, path, names in extra_worlds(map_id, manifest):
        extra[rel] = path
        paths.append((rel, names))
    paths.extend((family.side_relpath(identifier(side)), names) for side, names in assets["sides"].items())
    # A mod's preparation reads its map and its own armies from its add-ons (tools/zero_addon.py).
    found = {}
    if zero_addon.mod_add_ons():
        found[paths[0][0]] = zero_addon.map_archive(map_id, game)
        found.update((family.side_relpath(side), zero_addon.side_archive(side, game)) for side in assets["sides"])
    found.update(extra)
    if assets["sky"]:
        sky_rel = f"{family.planet_folder(map_id)}/spa_sky.lvl"
        if planned and planned.get("sky"):
            sky_rel = f"+{planned['sky']['read']}"
            found[sky_rel] = Path(planned["sky"]["path"])
        paths.append((sky_rel, [assets["sky"]]))
    result = []
    for rel, names in paths:
        path = found.get(rel) if found.get(rel) and found[rel].is_file() else game_path(game, *Path(rel).parts)
        if path is None:
            raise FileNotFoundError(rel)
        data = archive(path)
        # A map without a requested layer uses its root alone. A side without
        # individual package names is loaded whole.
        sections = package_sections(data, names)
        if (rel == paths[0][0] or rel in extra) and not names:
            sections = sections[:1]
        result.append((data, sections))
    for path in [*map(Path, (planned or {}).get("shared", ())), *family.shared_archive_paths(game)]:
        data = archive(path)
        result.append((data, list(iter_all_archives(data))))
    return result


def config_extras(tree):
    """Keep named non-particle blocks and fields the particle player omits."""
    extra = []
    for key, values, children in tree:
        if key in ("LightBeam", "EntityLight"):
            extra.append([key, values, children])
        elif key not in NAMES.values() or key in ("MinLodDist", "MaxLodDist", "BoundingRadius", "SoundName"):
            extra.append([key, values, children])
        else:
            nested = config_extras(children)
            if nested:
                extra.append([key, values, nested])
    return extra


def resources(archives):
    effects, models, rigs, textures = {}, {}, {}, {}
    for index, (data, sections) in enumerate(archives):
        packages = {(b, e): f"{h:08x}" for h, b, e in named_subarchives(data)}
        for start, end in sections:
            nodes = chunks(data, start, end)
            skeletons = {}
            for tag, b, e in nodes:
                if tag == b"skel":
                    rig = parse_skeleton(data, b, e)
                    if rig:
                        name = rig["name"].lower()
                        rig["source"] = {"archive": index, "package": packages.get((start, end))}
                        rigs.setdefault(name, rig)
                        skeletons[name] = rig
            for tag, b, e in nodes:
                if tag == b"fx__":
                    name = child(data, b, e, b"NAME")
                    if name:
                        effects.setdefault(u32(data, name[0]), (data, b, e))
                elif tag == b"modl":
                    name, full = lod_name(node_name(data, b, e) or "")
                    if full:
                        models.setdefault(name.lower(), (data, b, e, skeletons))
        collect_textures(data, textures, sections, decodable=SWBF2_DECODABLE)
    # A skeleton by itself in an earlier package must not displace the rig
    # beside the selected mesh. This is the rig parse_model binds its parts to.
    for name, (_, _, _, local) in models.items():
        if name in local:
            rigs[name] = local[name]
    return effects, models, rigs, textures


def class_target(key):
    if key.startswith("WeaponName") or key in ("Weapon", "OffhandWeapon"):
        return ("wpnc",)
    if key.startswith("Explosion") or key == "FinalExplosion":
        return ("expc",)
    if key.endswith("OrdnanceName"):
        return ("ordc", "entc")
    if key.startswith("Class") or key in ("AttachOdf", "DropItemClass", "SpawnClass"):
        return ("entc",)
    return ()


ROUND_FIELDS = set("""
Velocity LifeSpan Range Gravity LaserTexture LaserWidth LaserLength LaserGlowColor GlowLength BlurLength
FadeOutTime LightColor LightRadius ImpactEffect ImpactEffectTerrain ImpactEffectStatic ImpactEffectSoft
ImpactEffectRigid ImpactEffectWater ImpactEffectShield
""".split())


def glow_textures(rounds):
    """The shared glow texture, when a round that draws a glow strip is in the pack."""
    return {GLOW_TEXTURE} if any(r.get("base") in GLOW_ROUND_BASES for r in rounds.values()) else set()


def bindings(catalog, seeds, definitions, links=None, rounds=None, flashes=None, skipped=None):
    """Walk owned slots, ordnance, explosions, attachments and spawned entities."""
    skipped = [] if skipped is None else skipped
    pending = list(seeds)
    visited = set()
    result, classes, laser_textures = {}, {}, set()
    while pending:
        tag, name = pending.pop()
        name = name.lower()
        if (tag, name) in visited:
            continue
        visited.add((tag, name))
        cls = resolve_class(tag, name, catalog)
        if cls is None:
            continue
        if problem := cls.get("parentProblem"):
            skip_resource(skipped, f"{tag}/{name}", f"class parent {problem['parent']!r}: {problem['reason']}")
            continue
        props = [(ODF_NAMES.get(k, k), v) for k, v in cls["props"]]
        if tag == "entc":
            classes[name] = props
        if rounds is not None and tag == "ordc" and cls["engineBase"] in ("bolt", "laser", "bullet", "fatray", "beam"):
            with resource(skipped, f"ordc/{name}"):
                fields = effective(cls, ROUND_FIELDS)
                string_keys = {"LaserTexture", *(key for key in fields if key.startswith("ImpactEffect"))}
                checked_fields(fields, string_keys, ("LaserGlowColor", "LightColor"))
                rounds[f"ordc/{name}"] = {"base": cls["engineBase"], **fields}
        if flashes is not None and tag == "wpnc":
            settings = effective({"props": props}, FLASH_FIELDS)
            if settings:
                flashes[f"wpnc/{name}"] = {"disabled": True}
                with resource(skipped, f"wpnc/{name} flash"):
                    flashes[f"wpnc/{name}"] = checked_fields(settings, ("MuzzleFlash",), ("FlashColor", "FlashLightColor"))
        refs = defaultdict(list)
        if tag == "entc" and cls["engineBase"].lower() == "soldier":
            for key, effect in BUFF_EFFECTS.items():
                if fnv1a(effect) in definitions:
                    refs[key] = [effect]
        for key, value in props:
            words = value.split()
            # A buff effect is a single inherited slot. A child can replace
            # or clear its parent's glow, including the stock default.
            if key in BUFF_EFFECTS:
                refs[key] = words[:1]
                continue
            if not words:
                continue
            target = words[0].lower()
            for next_tag in class_target(key):
                if target in catalog[next_tag]:
                    if links is not None:
                        owners = links.setdefault(f"{tag}/{name}", {})
                        owners.setdefault(key, []).append(f"{next_tag}/{target}")
                    pending.append((next_tag, target))
                    break
            if key == "LaserTexture":
                laser_textures.add(value)
            # Preserve even an unidentified property when its value resolves
            # to an effect. Conversely keep a known field with a missing group.
            if key in EFFECT_FIELDS or (re.fullmatch(r"[0-9a-f]{8}", key) and fnv1a(target) in definitions):
                refs[key].append(words[0])
        if refs:
            result[f"{tag}/{name}"] = dict(refs)
    return result, classes, laser_textures


def attachments(props):
    """(effect, hardpoint, pause) in ODF order, as the 2005 game attaches them. An AttachToHardPoint's second
    word is the pause in seconds before the effect plays again once it has ended (none: it plays once)."""
    pending = None
    found = 0
    for key, value in props:
        if key == '576b09cd':  # Retail combined effect-name / hardpoint property.
            words = value.split()
            if len(words) == 2 and found < MAX_ATTACHED:
                found += 1
                yield words[0], words[1], 0.0
        elif key in ('6a6c7e0d', 'AttachEffect'):
            pending = value
        elif key == 'AttachOdf':
            pending = None
        elif key == 'AttachToHardPoint' and pending and found < MAX_ATTACHED:
            found += 1
            words = value.split()
            pause = 0.0
            if len(words) > 1:
                try:
                    pause = max(finite(words[1]), 0.0)
                except ValueError:
                    pause = 0.0
            yield pending, words[0] if words else value, pause


def placements(instances, classes, rigs):
    placed, missing = [], set()
    for instance in instances:
        name = instance["class"].lower()
        props = [*classes.get(name, ()), *instance["props"]]
        model = dict(props).get("GeometryName", name).lower().removesuffix(".msh")
        rig = rigs.get(model)
        joints = {n.lower(): m for n, m in zip(rig["names"], rig["model"])} if rig else {}
        for effect, node, pause in attachments(props):
            local = joints.get(node.lower())
            if local is None:
                missing.add((name, effect, node))
            else:
                entry = {"effect": effect.lower(), "owner": instance["name"], "hardpoint": node,
                         "matrix": mul(mat4(instance["xfrm"]), local)}
                if pause > 0:
                    entry["repeat"] = pause
                placed.append(entry)
    return placed, sorted(missing)


# These replacements keep the same model, identity frame and authored
# offsets as the original rig. Only the name of the root changed.
ENGINE_ROOTS = {
    ("all_fly_awing", "all_fly_awing", "dummyroot"): "dummyroot1",
    ("imp_fly_tiebomber_sc", "imp_fly_tiebomber", "tie_bomber"): "tie_bomber_mesh",
    ("all_fly_gunship_sc", "all_la_at_gunship", "dummyroot"): "gunship",
    ("rep_fly_gunship_sc", "rep_la_at_gunship", "dummyroot"): "gunship",
}


def mount_joint(kind, fields, rig, joints, name=None, model=None):
    """Resolve the joint before composing its authored local offset."""
    node = fields.get("AttachPoint", "").lower()
    if not node or node in joints:
        return node
    # Some stock contrail records pad just one of four references to the same
    # joint. Preserve a literal match and never turn a blank name into a socket.
    node = node.strip() or node
    if node in joints:
        return node
    # Capital ship generators refer to hp_damage3 but the model supplies
    # hp_damage_3. Only use the same number on this rig, and only if unique.
    if kind == "Damage" and (suffix := NUMBERED_DAMAGE.fullmatch(node)):
        candidate = "hp_damage_" + suffix[1]
        if candidate in joints and sum(n.lower() == candidate for n in rig["names"]) == 1:
            return candidate
    # The droid gunship's paired contrails name dummyroot but its model calls
    # the identity root dummynode. Only an explicit offset at that unique root
    # can be used unchanged in model space.
    candidate = ENGINE_ROOTS.get((name, model, node))
    if candidate is None and kind == "Contrail" and node == "dummyroot":
        candidate = "dummynode"
    if (candidate and (kind == "Contrail" or (kind == "Thrust" and name == "all_fly_awing"))
            and "AttachOffset" in fields
            and joints.get(candidate) == IDENTITY and rig["names"][0].lower() == candidate
            and sum(n.lower() == candidate for n in rig["names"]) == 1):
        parents = rig.get("parents", ())
        if parents and parents[0] == "" and parents.count("") == 1:
            return candidate
    return node


def mounting_points(classes, rigs, skipped=None, unresolved=None):
    """Resolve each exhaust, contrail and damage socket independently."""
    skipped = [] if skipped is None else skipped
    result, missing = {}, set()
    for name, props in classes.items():
        settings = dict(props)
        model = settings.get("GeometryName", name).lower().removesuffix(".msh")
        rig = rigs.get(model)
        joints = {n.lower(): m for n, m in zip(rig["names"], rig["model"])} if rig else {}
        entries, current = [], {}
        for key, value in props:
            for kind, first in (("Damage", "StartPercent"), ("Contrail", "Effect"), ("Thrust", "Effect")):
                if key.startswith(kind):
                    field = key[len(kind):]
                    if field == first:
                        current[kind] = {}
                        entries.append((kind, current[kind]))
                    if kind in current:
                        current[kind][field] = value
                    break
        mounts = []
        for kind, fields in entries:
            if "Effect" not in fields:
                continue
            effect = fields["Effect"].lower()
            with resource(skipped, f"{name}/{kind}/{effect}"):
                entry = {"kind": kind.lower(), "effect": effect}
                node = mount_joint(kind, fields, rig, joints, name, model)
                if node:
                    entry["joint"] = node
                local = joints.get(node) if node else IDENTITY
                if local is None:
                    missing.add((name, effect, node))
                    if unresolved is not None:
                        # Report each authored offset even when several mounts
                        # share one missing joint in the compact summary.
                        stem = node.rstrip("0123456789_")
                        candidates = [n for n in joints if n.startswith(("hp_damage", "dummy", "engine"))
                                      or (stem and n.startswith(stem))]
                        unresolved.append({"class": name, "model": model, **entry,
                                           "source": (rig or {}).get("source"), "candidates": candidates[:16],
                                           "offset": fields.get("AttachOffset")})
                    continue
                shift = IDENTITY.copy()
                if "AttachOffset" in fields:
                    try:
                        shift[12:15] = scanned_numbers(fields["AttachOffset"], 3)
                    except ValueError as error:
                        raise ValueError(f"attachment offset needs three coordinates ({error})") from None
                for key in ("StartPercent", "StopPercent", "EffectScale", "InheritVelocity",
                            "EffectMinScale", "EffectMaxScale", "EffectScaleStart", "EffectMinSpeed"):
                    if key in fields:
                        entry[key] = finite(fields[key])
                if kind == "Damage" and entry.get("StopPercent", 0) > entry.get("StartPercent", 0):
                    print(f"{name}/{effect}: inverted damage interval "
                          f"{entry.get('StartPercent', 0)} to {entry['StopPercent']} percent", file=sys.stderr)
                entry["matrix"] = [finite(n) for n in mul(local, shift)]
                mounts.append(entry)
        if mounts:
            with resource(skipped, f"{name}/mount limits"):
                result[name] = {"mounts": mounts, "maxHealth": finite(settings.get("MaxHealth", 0)),
                                "minSpeed": finite(settings.get("MinSpeed", 0)), "maxSpeed": finite(settings.get("MaxSpeed", 0))}
    return result, missing


def light_beams(tree):
    result = []
    for key, _, children in tree:
        if key != "LightBeam":
            continue
        fields = {k: v for k, v, _ in children}
        def widths(key):
            v = fields.get(key, [0.])
            return [finite(v[0]), finite(v[-1])]
        record = {"length": fields.get("Length", [0.])[0], "start": widths("InitialWidth"),
                       "end": widths("FinalWidth"), "color": (fields.get("Color", []) + [255.] * 4)[:4],
                       "beam": fields.get("BeamIntensity", [0.])[0], "flare": fields.get("FlareIntensity", [0.])[0],
                       "fade": fields.get("FadeFactor", [1.])[0], "fadeLength": fields.get("FadeLength", [1.])[0],
                       "distance": fields.get("DrawDistance", [0.])[0]}
        result.append(checked_fields(record, (), ("start", "end", "color")))
    return result


def particle_materials(tree):
    """Geometry blocks in the same order as the shared particle reader."""
    for key, _, children in tree:
        if key == "ParticleEmitter":
            yield next((body for tag, _, body in children if tag == "Geometry"), ())
            yield from particle_materials(children)
        elif key in ("LightningBolt", "Shield"):
            yield ()


def blur_settings(tree, particles):
    """Read the material settings when inspecting an isolated FX config."""
    particle_settings(tree, particles, {})


def particle_settings(tree, particles, images):
    for body, particle in zip(particle_materials(tree), particles, strict=True):
        geometry = particle.get("geometry", {})
        if geometry.get("blend") == "blur":
            fields = {key: values for key, values, _ in body}
            geometry["blurValue"] = fields.get("BlurValue", [0.])[0]
            geometry["blurRes"] = fields.get("BlurRes", [0.])[0]
        if geometry.get("emitters"):
            particle_settings(body, geometry["emitters"], images)
        if geometry.get("type") == "animated":
            fields = {key: values for key, values, _ in body}
            if fields.get("Looping"):
                geometry["looping"] = bool(finite(fields["Looping"][0]))
            # In 2005 FrameSize is a pixel extent. Older prepared effects
            # without explicit dimensions retain their square cell count.
            image = images.get((geometry.get("texture") or "").lower())
            if image is not None and fields.get("FrameSize"):
                size = fields["FrameSize"]
                width, height = (image.width, image.height) if hasattr(image, "width") else image[:2]
                x, y = finite(size[0]), finite(size[-1])
                if not (x.is_integer() and y.is_integer() and x > 0 and y > 0
                        and width % x == 0 and height % y == 0):
                    raise ValueError(f"invalid particle FrameSize {size} on {width}x{height}")
                cols, rows = width // int(x), height // int(y)
                geometry.update(frameColumns=cols, frameRows=rows,
                                totalFrames=min(geometry["totalFrames"], cols * rows))


def space_dust(tree):
    for key, kind, entries in tree:
        if key != "Effect" or [str(name).lower() for name in kind] != ["spacedust"]:
            continue
        fields = {key: values[0] for key, values, _ in entries if values}
        if fields.get("Enable") and fields.get("Texture"):
            return {"Texture": fields["Texture"].lower(), **{k: finite(fields[k]) for k in DUST_FIELDS if k in fields}}
    return None


def hdr_bloom(tree):
    """The world's bloom block, whatever its Enable says: the game makes the
    bloom for a world that declares one and the player's light bloom option
    turns it on or off. None for a world without one."""
    for key, kind, entries in tree:
        if key != "Effect" or [str(name).lower() for name in kind] != ["hdr"]:
            continue
        fields = {key: values[0] for key, values, _ in entries if values}
        return {k: finite(fields.get(k, default)) for k, default in HDR_FIELDS.items()}
    return None


def world_bloom(definitions, world, map_id):
    """The world's bloom block from the map's own level. The game makes its bloom from an effects config of the
    level that declares Effect("hdr"), whatever the config is called: most are named after the map, but Hoth's
    is hoth1, Kamino's kamino1 and Naboo's naboo2. The one named after the map is read first."""
    named = definitions.get(fnv1a(map_id))
    for data, b, e in ([named] if named else []) + [d for d in definitions.values() if d is not named and d[0] is world]:
        hdr = hdr_bloom(read_config(data, b, e))
        if hdr:
            return hdr
    return None


def shadow_intensity(tree):
    """The world's Shadow effect intensity (0..1) when enabled, or None when absent."""
    for key, kind, entries in tree:
        if key != "Effect" or [str(name).lower() for name in kind] != ["shadow"]:
            continue
        fields = {key: values[0] for key, values, _ in entries if values}
        if "Enable" in fields and not fields["Enable"]:
            return None
        value = finite(fields.get("Intensity", SHADOW_DEFAULT_INTENSITY))
        return max(0.0, min(1.0, value))
    return None


def world_shadow(definitions, world, map_id):
    """The world's Shadow intensity from the map's own level effects configs."""
    named = definitions.get(fnv1a(map_id))
    for data, b, e in ([named] if named else []) + [d for d in definitions.values() if d is not named and d[0] is world]:
        intensity = shadow_intensity(read_config(data, b, e))
        if intensity is not None:
            return intensity
    return None


def beam_image(path):
    # A radial alpha mask for the flare. The tapered beam samples its white center.
    size = 33
    rgba = bytearray()
    for y in range(size):
        for x in range(size):
            r2 = (2 * x / (size - 1) - 1) ** 2 + (2 * y / (size - 1) - 1) ** 2
            rgba.extend((255, 255, 255, round(255 * max(0., 1. - r2) ** 2)))
    write_png(path, size, size, bytes(rgba))


def scope_models(group):
    for emitter in group:
        geometry = emitter.get("geometry", {})
        if model := geometry.get("model"):
            geometry["model"] = f"effects/{model.lower()}"
        scope_models(geometry.get("emitters", ()))


def population(group):
    count = 0
    for e in group:
        if "geometry" not in e:
            continue
        # The player limits each burst to 128 births and intervals to at least 1 ms.
        interval = max(0.001, min(map(finite, e["burstDelay"])))
        lifetime = finite(e["transformer"]["lifetime"])
        bursts = 1 + math.ceil(min(float(PARTICLE_LIMIT), max(0., lifetime) / interval))
        live = math.ceil(min(128, max(map(finite, e["burstCount"])))) * bursts
        limits = [finite(n) for n in e["maxParticles"]]
        if min(limits) >= 0:
            live = min(live, math.ceil(min(PARTICLE_LIMIT, max(limits))))
        count += max(0, live) * (1 + population(e["geometry"].get("emitters", ())))
    return min(PARTICLE_LIMIT, count)


def particle_budget(effects, bindings, placed):
    """Reserve for one simultaneous activation per source, up to the shared display limit."""
    sources = Counter(n.lower() for fields in bindings.values() for names in fields.values() for n in names)
    sources.update(item["effect"] for item in placed)


    total = sum(sources[name] * population(group) for name, group in effects.items())
    return 1 << (min(PARTICLE_LIMIT, max(1, total)) - 1).bit_length()


def asteroid_seeds(manifest, catalog, skipped=None):
    """Resolve script-only asteroid classes (and genuinely available ChildAsteroid
    classes) requested by FillAsteroidRegion / FillAsteroidPath in `manifest`
    against the mission's scoped class catalog.

    Returns (seeds, missing) where `seeds` is a list of ("entc", name) pairs and
    `missing` is a list of diagnostic dicts for requested asteroid classes, child
    asteroids, or asteroid explosion classes genuinely absent or non-asteroid in
    the mission's scoped archives. Never aliases or substitutes missing classes.
    """
    from extract_swbf2 import _manifest_asteroid_requests

    queue = [(name, None) for name in _manifest_asteroid_requests([manifest])]
    seen = set()
    seeds = []
    missing = []
    index = 0
    while index < len(queue):
        name, parent = queue[index]
        index += 1
        if name in seen:
            continue
        seen.add(name)
        cls = resolve_class("entc", name, catalog)
        if cls is None:
            entry = {"class": name, "reason": "missing from mission class catalog"}
            if parent is not None:
                entry["parent"] = parent
                entry["reason"] = "ChildAsteroid missing from mission class catalog"
            missing.append(entry)
            continue
        if problem := cls.get("parentProblem"):
            if skipped is not None:
                skip_resource(skipped, f"entc/{name}", f"class parent {problem['parent']!r}: {problem['reason']}")
            continue
        if (cls.get("engineBase") or "").lower() != "asteroid":
            entry = {"class": name, "reason": f"class base is {cls['engineBase']!r}, not 'asteroid'"}
            if parent is not None:
                entry["parent"] = parent
                entry["reason"] = f"ChildAsteroid base is {cls['engineBase']!r}, not 'asteroid'"
            missing.append(entry)
            continue
        seeds.append(("entc", name))
        explosions = {}
        for raw_key, value in cls["props"]:
            key = ODF_NAMES.get(raw_key, raw_key)
            if not isinstance(value, str):
                continue
            words = value.split()
            if key == "ChildAsteroid":
                if words:
                    child_name = words[0].strip().lower().removesuffix(".odf")
                    if child_name and child_name not in seen:
                        queue.append((child_name, name))
            elif "expc" in class_target(key):
                explosions[key] = words[0].lower() if words else ""
        for key, target in explosions.items():
            if target and target not in catalog["expc"]:
                missing.append({"class": name, "property": key, "target": f"expc/{target}",
                                "reason": "explosion class missing from mission class catalog"})
    return seeds, missing


def write_pack(game, root, map_id, manifest):
    from extract import write_meshes, write_textures
    from extract_swbf2 import selected_side_classes

    mission = identifier(manifest["script"])
    assets = mission_assets(manifest, identifier(map_id))
    archives = sources(game, map_id, assets, manifest)
    worlds = 1 + len(extra_worlds(map_id, manifest))
    definitions, model_nodes, rigs, texture_nodes = resources(archives)
    catalog = class_catalog(archives, CLASSES)
    world, spans = archives[0]
    instances = [obj for data, data_spans in archives[:worlds] for start, end in data_spans
                 for tag, b, e in chunks(data, start, end) if tag == b"wrld"
                 for obj in instance_records(data, b, e, property_name)]
    # A mod's map may be fought in a world of another name (tools/zero_addon.py mod_worlds): its effects
    # configs are named after the world.
    import zero_addon
    world_name = zero_addon.map_archive(map_id, game).stem.lower() if zero_addon.mod_world(map_id) else map_id
    seeds = set()
    shared = archives[worlds + len(assets["sides"]) + int(bool(assets["sky"])):]
    for i, requests in enumerate(assets["sides"].values(), worlds):
        # As in side preparation, only this army and its shared parents can
        # turn a package request into a literal class name.
        side = class_catalog([archives[i], *shared], CLASSES)
        selected, _ = selected_side_classes(*archives[i], requests, side)
        seeds.update(("entc", name) for name in selected if name.lower() in side["entc"])
    seeds.update(("entc", obj["class"]) for obj in instances)
    # Spawn-pad overrides can refer to classes not mentioned in their ODF.
    seeds.update((tag, value) for obj in instances for key, value in obj["props"] for tag in class_target(key))
    links, rounds, flashes = {}, {}, {}
    skipped = []
    asteroids, missing_asteroids = asteroid_seeds(manifest, catalog, skipped)
    seeds.update(asteroids)
    if missing_asteroids:
        summary = ", ".join(
            f"{row.get('target') or row['class']} ({row['reason']})" for row in missing_asteroids[:16]
        )
        print(f"{mission}: {len(missing_asteroids)} unresolved asteroid FX references including {summary}",
              file=sys.stderr, flush=True)
    bound, classes, textures = bindings(catalog, sorted(seeds), definitions, links, rounds, flashes, skipped)
    textures |= glow_textures(rounds)
    world_effects = definitions.get(fnv1a(world_name))
    dust = hdr = shadow = None
    if world_effects:
        with resource(skipped, f"{map_id}/space dust"):
            dust = space_dust(read_config(*world_effects))
    with resource(skipped, f"{map_id}/bloom"):
        hdr = world_bloom(definitions, world, world_name)
    with resource(skipped, f"{map_id}/shadow"):
        shadow = world_shadow(definitions, world, world_name)
    if dust:
        textures.add(dust["Texture"])
    unresolved = []
    mounts, missing_mounts = mounting_points(classes, rigs, skipped, unresolved)
    placed, missing_nodes = [], set()
    for obj in instances:
        with resource(skipped, f"{obj['name']}/attachments"):
            attached, absent = placements([obj], classes, rigs)
            for entry in attached:
                entry["matrix"] = [finite(n) for n in entry["matrix"]]
            placed.extend(attached)
            missing_nodes.update(absent)
    images = {name.lower(): image for name, image in texture_nodes.items()}
    sky_groups, sky_defs, sky_images = {}, {}, {}
    with resource(skipped, f"{map_id}/sky"):
        plan = zero_addon.mod_world(map_id) or {}
        family = profile(SWBF2)
        sky = plan.get("sky") or {}
        layers, source, local = zero_dome_fx.selected_dome(
            archives, worlds + len(assets["sides"]), assets["sky"],
            plan["worlds"][0]["read"] if plan else family.map_relpath(map_id),
            sky.get("read") or f"{family.planet_folder(map_id)}/spa_sky.lvl")
        if any(k == "Effect" for key, _, body in layers if key == "DomeModel" for k, _, _ in body):
            sky_defs, sky_models, sky_rigs, local_images = resources([local])
            sky_images = {**images, **{n.lower(): image for n, image in local_images.items()}}
            for row in zero_dome_fx.placements(layers, source, sky_models, sky_rigs, skipped, missing_nodes):
                sky_groups[row["effect"]] = row["sky"]
                placed.append(row)
    wanted = {name.lower() for fields in bound.values() for values in fields.values() for name in values}
    wanted.update(item["effect"] for item in placed)
    effects, extensions, beams, models, missing = {}, {}, {}, set(), []
    for name in sorted(wanted):
        dome = sky_groups.get(name)
        key = fnv1a(dome["name"] if dome else name)
        node = (sky_defs.get(key) if dome else None) or definitions.get(key)
        if node is None:
            missing.append(name)
            continue
        with resource(skipped, name):
            tree = read_config(*node)
            # Check even fields beyond the subset used for drawing.
            validate_config(tree)
            particles = emitters(tree)
            particle_settings(tree, particles, sky_images if dome else images)
            if dome:
                zero_dome_fx.scope_sprites(particles, dome["follow"], sky_images, texture_nodes)
            population(particles)
            beam = light_beams(tree)
            extra = config_extras(tree)
            check_record_depth(particles)
            try:
                check_record_depth(extra, "unused effect fields nesting")
            except ValueError as exc:
                # Nothing reads these fields. Each emitter of a long chain sits inside the previous one, so
                # its fields nest deeper than the reader takes (a 26-emitter chain reaches 55): the effect
                # keeps its emitters and goes without them.
                print(f"Leaving out the unused fields of effect {name}: {exc}", file=sys.stderr, flush=True)
                extra = []
            used, meshes = emitter_assets(particles)
            scope_models(particles)
            effects[name] = particles
            if beam:
                beams[name] = beam
            if extra:
                extensions[name] = extra
            textures.update(used)
            models.update(m.lower() for m in meshes)
        if name not in effects:
            missing.append(name)
    absent = [name for name in missing if name and name != "0"]
    if absent:
        print(f"{mission}: {len(absent)} unresolved named effects including {', '.join(absent[:16])}", file=sys.stderr)
    # Guns with flash settings share a mesh, tinted and timed by the weapon.
    muzzle_model = "com_sfx_muzzleflash" if any("MuzzleFlash" in fields for fields in flashes.values()) else None
    if muzzle_model:
        models.add(muzzle_model)
    meshes = {}
    for name in sorted(models):
        if name in model_nodes and (model := parse_model(*model_nodes[name], swbf2=True)):
            meshes[name] = model[1]
            textures.update(image for part in model[1] for image in material_textures(part))

    out = root / "maps" / map_id / "effects" / mission
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        stage = Path(tmp)
        packed = write_meshes(meshes, sorted(meshes), stage, "models", swbf2=True)
        dome_textures = {key for key in textures if key.startswith("sky/")}
        paths = write_textures(texture_nodes, textures - dome_textures, stage / "textures")
        if dome_textures:
            # safe_name flattens slashes. Keep sky/foo distinct from sky_foo.
            scoped = write_textures(texture_nodes, dome_textures, stage / "sky" / "textures")
            paths.update({name: f"sky/{path}" for name, path in scoped.items()})
        if beams:
            beam_image(stage / "beam.png")
        missing_info = {"effects": missing, "invalid": skipped, "mounts": unresolved,
                        "models": sorted(models - meshes.keys()),
                        "textures": sorted(textures - paths.keys()),
                        "hardpoints": sorted(set(missing_nodes) | missing_mounts)}
        if missing_asteroids:
            missing_info["asteroids"] = missing_asteroids
        data = {"version": PACK_VERSION, "rounds": rounds, "flashes": flashes, "beams": beams, "effects": effects,
                "spaceDust": dust, "hdr": hdr, "shadowIntensity": shadow, "bloomFromLevel": True, "attachRepeat": True, "particleBudget": particle_budget(effects, bound, placed),
                "models": packed, "textures": paths, "bindings": bound,
                "muzzleModel": f"effects/{muzzle_model}" if muzzle_model in packed else None,
                "instances": placed, "mounts": mounts, "mountJoints": MOUNT_JOINTS_VERSION,
                "links": links, "extensions": extensions,
                "missing": missing_info}
        # Publish complete resources before their description. Replacing files
        # also leaves any hard-linked copy of a previous preparation intact.
        for file in sorted(stage.rglob("*")):
            if file.is_file():
                write_if_changed(out / file.relative_to(stage), file.read_bytes())
        write_if_changed(out / "effects.json", json.dumps(data, sort_keys=True, allow_nan=False).encode())
    print(f"{map_id}: {len(effects)}/{len(wanted)} named effects, {len(placed)} placed emitters, "
          f"{len(packed)}/{len(models)} models, {len(paths)}/{len(textures)} textures, "
          f"{len(unresolved)} unresolved mounts, {len(skipped)} invalid effect resources skipped", flush=True)
    return out


def pack_current(out):
    try:
        pack = json.loads((out / "effects.json").read_bytes())
        # A pack from before the world's bloom was read is prepared again, and one without a bloom from before
        # every effects config of the level was searched for it.
        if pack.get("version") != PACK_VERSION or "hdr" not in pack:
            return False
        if pack["hdr"] is None and not pack.get("bloomFromLevel"):
            return False
        # A pack from before an attached effect's pause before it plays again was kept is prepared again.
        if not pack.get("attachRepeat"):
            return False
        # Refresh just the old packs that dropped a possible mount. A new
        # pack may still report a genuinely absent joint.
        joints = pack.get("mountJoints")
        if joints != MOUNT_JOINTS_VERSION:
            for _, _, node in pack.get("missing", {}).get("hardpoints", ()):
                if not joints and (node != node.strip() or node.lower() == "dummyroot"):
                    return False
                if NUMBERED_DAMAGE.fullmatch(node.strip().lower()):
                    return False
        if any(OLD_DEPTH_REASON in str(row.get("reason", "")) for row in pack.get("missing", {}).get("invalid", ())):
            return False
        if any(not isinstance(pack.get(k), dict) for k in
               ("effects", "models", "textures", "bindings", "mounts", "links", "rounds", "beams")):
            return False
        # A pack from before the glow texture was exported is prepared again, unless the game has none.
        if glow_textures(pack["rounds"]) and GLOW_TEXTURE not in pack["textures"] \
                and GLOW_TEXTURE not in pack.get("missing", {}).get("textures", ()):
            return False
        files = list(pack["textures"].values())
        if pack["models"]:
            files.extend(("models.bin", "models_index.bin"))
        if pack["beams"]:
            files.append("beam.png")
        return all(not Path(name).is_absolute() and ".." not in Path(name).parts and (out / name).is_file()
                   for name in files)
    except (AttributeError, KeyError, OSError, RecursionError, TypeError, ValueError):
        return False


def add_step(steps, state, root, map_id, mission, action):
    """One step writes the effect pack of every mission of the map (`mission`: a script name or a list of
    them). Returns the pack descriptor's path, or a tuple of them for a list."""
    from prepare import step

    key = f"effects:{map_id}"
    missions = [mission] if isinstance(mission, str) else list(mission)
    outs = [root / "maps" / identifier(map_id) / "effects" / identifier(m) for m in missions]
    if state.done(key) and not all(pack_current(out) for out in outs):
        state.data["done"].remove(key)
    steps.append(step(key, "core", f"{map_id} effects", len(outs), True, action))
    records = tuple((out / "effects.json").relative_to(root).as_posix() for out in outs)
    return records[0] if isinstance(mission, str) else records


if __name__ == "__main__":
    from ktx2 import encode_optional
    from zero_paths import GAME, PUBLIC
    # zero_fx2.py MAP MANIFEST...: the effect pack of each mission of the map, in one run.
    for manifest in sys.argv[2:]:
        pack = write_pack(GAME, PUBLIC, sys.argv[1], json.loads(Path(manifest).read_bytes()))
        # The compressed copies of the pack's textures, made once the pack is in place: never inside its
        # temporary folder, whose files are gone when it is (optional, as for the map's own textures).
        encode_optional([pack])
