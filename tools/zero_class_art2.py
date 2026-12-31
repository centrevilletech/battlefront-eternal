"""The battle art named by classes in a prepared 2005 map."""
import hashlib
import json
import math
import mmap
from pathlib import Path
import tempfile

from portable_math import cos, sin
from ucfb import chunks, iter_all_archives, node_name
from zero_hud_chunks2 import ArchiveBudget, checked_chunks
from zero_hud_icon import equipment, extent, parts, pose_weapon, raster
from zero_model import material_textures
from zero_outputs2 import check_existing, named_image_matches
from zero_texture import SWBF2_DECODABLE, decode_texture, write_png
from zero_paths import write_text_lf  # noqa: E402
from zero_retry import replace  # noqa: E402


BITMAP_FIELDS = {"maptexture", "icontexture", "healthtexture", "scopetexture", "reticuletexture"}
MODEL_FIELDS = {"hudtag", "hudmodel"}


def references(classes, fields):
    # The admitted class tables include ancestors, weapons and ordnance.
    # Walk ordered pairs so a repeated field in another seat also gets its art.
    return {value.lower() for bucket in classes.values() for cls in bucket.values()
            for field, value in cls["props"] if value and field.lower() in fields}


def named_nodes(data, sections, tag, names):
    for start, end in sections:
        for kind, body, stop in chunks(data, start, end):
            if kind == tag:
                name = (node_name(data, body, stop) or "").lower()
                if name in names:
                    yield name, body, stop


def installed_nodes(game, tag, names):
    """Keep each matching resource's archive open until the caller advances the iterator."""
    if not names:
        return
    for path in sorted(game.rglob("*")):
        if path.suffix.lower() != ".lvl" or not path.is_file() or path.stat().st_size < 8:
            continue
        with path.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
            for name, body, stop in named_nodes(data, iter_all_archives(data), tag, names):
                yield name, data, body, stop


def pixels(image):
    width, height = image.width, image.height
    if not (0 < width <= 4096 and 0 < height <= 4096 and width * height <= 4_194_304):
        raise ValueError(f"Invalid class artwork dimensions {width} by {height}")
    return width, height, bytes(image.rgba)


def bitmap_images(names, textures, game):
    """Admitted art wins. Copies elsewhere must agree before they can supply a missing name."""
    images = {}
    for name, image in textures.items():
        key = name.lower()
        if key in names and key not in images:
            images[key] = pixels(image)
    missing = names - images.keys()
    ambiguous = set()
    for name, archive, body, stop in installed_nodes(game, b"tex_", missing):
        data = archive[body:stop]
        parsed = decode_texture(data, 0, len(data), lazy=True, decodable=SWBF2_DECODABLE)
        if not parsed or parsed[1] is None:
            raise ValueError(f"Unsupported installed class bitmap {name!r}")
        image = pixels(parsed[1])
        if images.setdefault(name, image) != image:
            ambiguous.add(name)
    for name in ambiguous:
        del images[name]
    return images, ambiguous


def named_models(names, sources, game, weapons):
    """Read the actual icon segments, including models without a HUD name prefix."""
    models, rotations = {}, {}
    budget = ArchiveBudget()
    installed = None

    def add_model(name, data, body, stop, sections=()):
        nonlocal source_placements, installed
        fields = list(checked_chunks(data, body, stop, budget))
        model = parts(data, fields, budget)
        models.setdefault(name, []).append(model)
        if name not in weapons:
            return
        # An override may supply only the mesh. Prefer its own placement,
        # then consult the shared HUD at most once for this map.
        from zero_battle_ui2 import installed_weapon_placements, weapon_placements, weapon_rotation
        if source_placements is None:
            source_placements = weapon_placements(data, sections)
        placements = source_placements
        if name not in placements:
            if installed is None:
                installed = installed_weapon_placements(game)
            placements = installed
        if name in placements:
            # Keep the existing projection of upright gadgets. A rigid barrel needs its
            # placement too when the HUD lays it across the row (see stands_on_end).
            posed = pose_weapon(data, body, stop, name, model)
            rotation = weapon_rotation(name, placements)
            if rotation and not posed:
                x, y, z = map(math.radians, rotation)
                if not (abs(sin(y)) > 0.9 and cos(x) > 0.9 and cos(z) > 0.9):
                    rotation = None
            rotations[name] = rotation

    for data, sections in sources:
        source_placements = None
        for name, body, stop in named_nodes(data, sections, b"modl", names - models.keys()):
            if name not in models:
                add_model(name, data, body, stop, sections)
    # Keep the alternatives until they have been projected with their diffuse art.
    source_placements = {}
    for name, data, body, stop in installed_nodes(game, b"modl", names - models.keys()):
        add_model(name, data, body, stop)
    return models, rotations


def check_art_directory(directory):
    # The map and its HUD folder belong to preparation. A library above them can be linked.
    check_existing(directory.parent, directory=True)
    check_existing(directory, directory=True)


def publish(directory, images, catalog):
    """An identifier is a catalog key. Only digest names ever become bitmap paths."""
    check_art_directory(directory)
    directory.mkdir(parents=True, exist_ok=True)
    record = directory / "catalog.json"
    check_existing(record, directory=False)
    paths = {}
    with tempfile.TemporaryDirectory(dir=directory) as temp:
        work = Path(temp)
        candidate = work / "image"
        for name, (width, height, rgba) in sorted(images.items()):
            write_png(candidate, width, height, rgba)
            file = hashlib.sha256(candidate.read_bytes()).hexdigest() + ".png"
            paths[name] = file
            replace(candidate, work / file)
        for file in work.iterdir():
            target = directory / file.name
            check_existing(target, directory=False)
            replace(file, target)
        catalog["textures"] = paths
        # Overlays merge these tables independently. A turn belongs to one image of a key.
        for key, rotation in catalog.get("facings", {}).items():
            catalog["facings"][key] = {"file": paths[key], "rotation": rotation}
        candidate = work / record.name
        write_text_lf(candidate, json.dumps(catalog, sort_keys=True))
        replace(candidate, record)


def catalog_current(directory):
    """Validate the PNGs a map needs, even if a damaged receipt also omits one."""
    try:
        check_art_directory(directory)
    except ValueError:
        return False
    record = directory / "catalog.json"
    check_existing(record, directory=False)
    catalog = json.loads(record.read_bytes())
    # A prior catalog with no projected models has nothing to regenerate.
    from zero_battle_ui2 import EQUIPMENT_ART
    if catalog["meshes"] and catalog.get("equipmentArt") != EQUIPMENT_ART:
        return False
    textures = catalog["textures"]
    if not isinstance(textures, dict) or not all(key in textures for key in catalog["meshes"].values()):
        return False
    # Only open entries enumerated locally. Catalog values never become paths.
    files = {p.name: p for p in directory.iterdir() if p.suffix == ".png"}
    return all(name in files and named_image_matches(files[name]) for name in set(textures.values()))


def loose_textures(textures, model_sets, taken=()):
    """The textures of a map's archives that no model draws and the world does not take: the
    art a battle's scripts and HUD name at run time (Space Assault's ship and system pictures)."""
    drawn = {name.lower() for name in taken}
    for models in model_sets:
        for parts in models.values():
            for part in parts:
                drawn.update(name.lower() for name in material_textures(part))
    return {name.lower() for name in textures if name.lower() not in drawn}


def write_map_art(directory, classes, textures, game, sources=(), loose=()):
    names = references(classes, BITMAP_FIELDS) | {name.lower() for name in loose}
    tags = references(classes, MODEL_FIELDS)
    weapons = references({"wpnc": classes.get("wpnc", {})}, MODEL_FIELDS)
    models, rotations = named_models(tags, sources, game, weapons)
    diffuse = {part["texture"].lower() for choices in models.values() for model in choices
               for part in model if part["texture"]}
    bitmaps, ambiguous = bitmap_images(names | diffuse | (tags - models.keys()), textures, game)
    images = {name: bitmaps[name] for name in names if name in bitmaps}
    aliases = {}
    conflicting_models = ambiguous & (tags - models.keys())
    missing_diffuse = {}
    extents, facings = {}, {}
    for name in sorted(tags):
        if name not in models:
            if name in bitmaps:
                aliases[name] = name
                images[name] = bitmaps[name]
            continue
        # Map art takes precedence over the shared battle pictures. Keep its
        # own visible plane, texture and vertex alpha on weapon overrides.
        rotation = rotations.get(name)
        choices = (equipment(model, bitmaps.get, extent(model, rotation), rotation) if name in weapons
                   else raster(model, bitmaps.get) for model in models[name])
        projection = next(choices)
        if any(other != projection for other in choices):
            conflicting_models.add(name)
            continue
        if projection is None:
            continue
        key = "mesh." + name
        while key in names or key in tags or key in images:
            key = "mesh." + key
        aliases[name] = key
        images[key] = projection
        extents[key] = extent(models[name][0], rotation)
        if name in weapons:
            facings[key] = rotation
        absent = {part["texture"].lower() for model in models[name] for part in model
                  if part["texture"] and part["texture"].lower() not in bitmaps}
        if absent:
            missing_diffuse[name] = sorted(absent)
    from zero_battle_ui2 import EQUIPMENT_ART
    publish(directory, images, {
        "equipmentArt": EQUIPMENT_ART,
        "meshes": aliases, "missingDiffuse": missing_diffuse,
        "bounds": {key: box for key, box in sorted(extents.items()) if box},
        # Record flat projections too. Older catalogs did not distinguish them from turned ones.
        "facings": facings,
        "missing": {"textures": sorted(names - bitmaps.keys() - ambiguous),
                    "meshes": sorted(tags - aliases.keys() - conflicting_models)},
        "ambiguous": {"textures": sorted(ambiguous), "meshes": sorted(conflicting_models)},
    })
