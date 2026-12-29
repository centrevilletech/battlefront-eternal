#!/usr/bin/env python3
"""Prepare the single-player battle interface from a Battlefront II installation."""
import argparse
import hashlib
import json
import mmap
from pathlib import Path
import re
import struct

from ucfb import chunks as ucfb_chunks, iter_all_archives, node_name
from zero_hud2 import (ArchiveBudget, ConfigError, archive_nodes, archive_path, atomic_output,
                       checked_chunks, companion_hud_archive, config_chunks, hud_files, lvl_pc_dir,
                       parse_entries, read_archive, to_jsonable, write_json)
from zero_load2 import _language_data, _locale_table, _picture

# How the language tables were read: 2 keeps a key's first (computer) wording where a table lists it twice
# (zero_load2._locale_table), 3 also in common.json's strings (zero_locl.localization); a catalog without the
# current value has the shared preparation step made again.
LANGUAGE_TABLES = 3
EQUIPMENT_ART = 5
from zero_shell import write_picture
from zero_texture import SWBF2_DECODABLE, decode_pixels, decode_texture
import zero_hud_icon

HUD = Path("common/hud")
MAX_TEXTURES = 2048
MAX_TOTAL_PIXELS = 48 * 1024 * 1024
# A native icon is at most 128 pixels across, plus possible ceil rounding.
NATIVE_PIXELS = 129 * 129
SAFE = re.compile(r"[a-z0-9][a-z0-9_.-]{0,126}\Z")


def _name(data, b, e):
    if not 1 < e - b <= 128 or data[e - 1] != 0 or b"\0" in data[b:e - 1]:
        raise ConfigError("invalid interface resource name")
    return data[b:e - 1].decode("latin1").lower()


def _resource(data, b, e, budget):
    fields = list(checked_chunks(data, b, e, budget))
    names = [_name(data, a, z) for tag, a, z in fields if tag == b"NAME"]
    if len(names) != 1:
        raise ConfigError("missing or ambiguous interface resource name")
    return names[0], fields


def _weapon_mesh_info(entries):
    """Collect {mesh_name: rotation_or_none} from 1playerhud weapon MeshInfo blocks."""
    result = {}

    def walk(nodes):
        for node in nodes or ():
            if (node.get("name") == "Model3D"
                    and node.get("values") in (["player1weapon1mesh"], ["player1weapon2mesh"])):
                for child in node.get("children") or ():
                    if child.get("name") != "MeshInfo":
                        continue
                    vals = child.get("values") or ()
                    if not vals or not isinstance(vals[0], str):
                        continue
                    name = vals[0].lower()
                    rot = None
                    for prop in child.get("children") or ():
                        if prop.get("name", "").lower() == "rotation":
                            rv = prop.get("values") or ()
                            if len(rv) == 3 and all(isinstance(v, (int, float)) for v in rv):
                                rot = (float(rv[0]), float(rv[1]), float(rv[2]))
                    result.setdefault(name, rot)
            walk(node.get("children"))

    walk(entries)
    return result


def _is_rotated_3d(rotation):
    return bool(rotation) and any(min(abs(a % 360.0), 360.0 - abs(a % 360.0)) > 15.0 for a in rotation)


def weapon_placements(data, sections):
    """Find a map source's own HUD without treating its other packages as interface data."""
    budget = ArchiveBudget()
    try:
        for section in sections:
            for tag, start, end in checked_chunks(data, *section, budget):
                if tag == b"hud_":
                    entries = parse_entries(data, start, end, budget=budget)
                    if entries[0]["name"] == "1playerhud":
                        return _weapon_mesh_info(entries)
    except ConfigError:
        # An optional map HUD can be unusable even when the model is valid.
        # Abandon this lookup, including on exhaustion of the archive budget.
        return {}
    return {}


def installed_weapon_placements(game):
    """Use the same installed or companion HUD as the shared catalog, when available."""
    try:
        tree = hud_files(game).get("1playerhud")
    except (ConfigError, OSError):
        return {}
    return _weapon_mesh_info(tree["entries"]) if tree else {}


def weapon_rotation(name, weapon_meshes):
    rotation = weapon_meshes.get(name)
    if name.startswith("hud_") or not _is_rotated_3d(rotation):
        return None
    return rotation


def _project_icon(name, model_parts, diffuse, weapon_meshes, remaining):
    rotation = weapon_rotation(name, weapon_meshes)
    bounds = zero_hud_icon.extent(model_parts, rotation)
    # These sit directly behind or beside the weapon at the same display scale.
    if name in weapon_meshes or name in {"hud_weapon_backdrop", "hud_weapon2_backdrop", "hud_infinite_ammo_icon"}:
        icon = zero_hud_icon.equipment(model_parts, diffuse, bounds, rotation, available=remaining)
    else:
        icon = zero_hud_icon.raster(model_parts, diffuse)
    centre_depth = zero_hud_icon.depth(model_parts, rotation) if rotation is not None else None
    return icon, bounds, centre_depth


def _mesh_textures(data, fields, budget):
    names = []
    for field, start, end in fields:
        if field != b"segm":
            continue
        for prop, a, z in checked_chunks(data, start, end, budget):
            if prop == b"TNAM" and z - a > 5 and struct.unpack_from("<I", data, a)[0] == 0:
                names.append(_name(data, a + 4, z))
    return names


def _hud_meshes(data, entries, budget, needed, extra=()):
    """Keep the first diffuse as the catalog fallback and collect every segment for projection."""
    result = {}
    for tag, b, e in entries:
        if tag != b"modl":
            continue
        name, fields = _resource(data, b, e, budget)
        if not name.startswith("hud_") and name not in extra:
            continue
        textures = _mesh_textures(data, fields, budget)
        if textures:
            result.setdefault(name, textures[0])
            if SAFE.fullmatch(name):
                needed.update(textures)
    return result


def write_battle_interface(lvl_pc, out, *, huds=None):
    """Publish a catalog after its archive-qualified elements, art and language tables."""
    art, meshes, languages, trees, extents, depths = {}, {}, {}, {}, {}, {}
    weapon_meshes = {}
    needed, cached = set(), {}
    remaining = MAX_TOTAL_PIXELS
    for stem in ("core", "common", "ingame"):
        source = read_archive(archive_path(lvl_pc, stem + ".lvl"))
        base = Path(stem) / hashlib.sha256(source).hexdigest()
        if stem == "core":
            locales, _ = _language_data(source)
            for language, bounds in sorted(locales.items()):
                if not SAFE.fullmatch(language):
                    raise ConfigError("invalid interface language identifier")
                table = {f"{key:08x}": value for key, value in _locale_table(source, *bounds).items()}
                path = base / (language + ".json")
                payload = json.dumps(table, ensure_ascii=False, separators=(",", ":")).encode()
                if len(payload) > 8 << 20:
                    raise ConfigError("oversized interface language table")
                with atomic_output(out, HUD / path) as dest:
                    dest.write_bytes(payload)
                languages[language] = path.as_posix()
            continue
        budget = ArchiveBudget()
        entries = list(archive_nodes(source, budget))
        if stem == "ingame":
            hud_trees = list((hud_files(lvl_pc) if huds is None else huds).values())
            for tree in hud_trees:
                name = tree["file"]
                if not SAFE.fullmatch(name):
                    raise ConfigError("invalid HUD tree name")
                path = base / (name + ".json")
                jsonable = to_jsonable(tree["entries"])
                write_json(out, HUD / path, {"file": name, "entries": jsonable})
                trees[name] = path.as_posix()
                if name == "1playerhud":
                    weapon_meshes = _weapon_mesh_info(jsonable)
            meshes.update(_hud_meshes(source, entries, budget, needed, extra=weapon_meshes))
            # If an interface mod moved HUD definitions and meshes into a companion HUD archive,
            # gather its textures and meshes beside ingame.lvl's.
            companion_path = companion_hud_archive(lvl_pc) if not config_chunks(source, b"hud_") else None
            companion_sources = []
            if companion_path is not None:
                comp_data = read_archive(companion_path)
                comp_budget = ArchiveBudget()
                comp_entries = list(archive_nodes(comp_data, comp_budget))
                comp_base = Path("ingame") / hashlib.sha256(comp_data).hexdigest()
                meshes.update(_hud_meshes(comp_data, comp_entries, comp_budget, needed, extra=weapon_meshes))
                companion_sources.append((comp_data, comp_entries, comp_budget, comp_base))
        else:
            companion_sources = []
        for cur_data, cur_entries, cur_budget, cur_base in [(source, entries, budget, base), *companion_sources]:
            for tag, b, e in cur_entries:
                if tag != b"tex_":
                    continue
                name, _ = _resource(cur_data, b, e, cur_budget)
                publish = (stem != "ingame" or name.startswith(("hud_", "flag_", "com_icon", "map_", "player_"))
                           or name.endswith("_icon") or name in meshes.values()
                           or name in ("statsscreens_bg", "tooltips_borderbox", "whitecircle"))
                if publish:
                    if not SAFE.fullmatch(name) and not name.startswith("_localize_"):
                        raise ConfigError("invalid HUD bitmap identifier")
                    if not re.fullmatch(r"[a-z0-9_.-]+", name):
                        raise ConfigError("invalid HUD bitmap path")
                elif name not in needed:
                    continue
                pic = _picture(cur_data, b, e, cur_budget)
                remaining -= pic.width * pic.height
                if remaining < 0 or (name not in art and name not in cached and len(art) + len(cached) >= MAX_TEXTURES):
                    raise ConfigError("HUD art exceeds the admission limit")
                rgba = decode_pixels(pic.fmt, memoryview(cur_data)[pic.start:pic.end], pic.width, pic.height)
                if not publish:
                    # Additional segment names can contain spaces. They are lookup keys only.
                    cached[name] = (pic.width, pic.height, rgba)
                    continue
                path = cur_base / (name + ".png")
                with atomic_output(out, HUD / path) as dest:
                    write_picture(dest, pic.width, pic.height, rgba)
                art[name] = path.as_posix()
        if stem == "ingame":
            from ktx2 import decode_png
            def diffuse(name):
                if name not in cached and name in art:
                    # These bounded images were written by this preparation step.
                    cached[name] = decode_png((Path(out) / HUD / art[name]).read_bytes())
                return cached.get(name)
            sources = [(source, entries, budget, base), *companion_sources]
            # Leave room for later models at native size. Spending the whole
            # budget on the first weapons could otherwise break large mods.
            models_left = sum(tag == b"modl" for _, nodes, _, _ in sources for tag, _, _ in nodes)
            models_left += len(weapon_meshes.keys() - meshes.keys())
            for cur_data, cur_entries, cur_budget, cur_base in sources:
                for tag, b, e in cur_entries:
                    if tag != b"modl":
                        continue
                    models_left -= 1
                    name, fields = _resource(cur_data, b, e, cur_budget)
                    if name not in meshes or not SAFE.fullmatch(name):
                        continue
                    model_parts = zero_hud_icon.parts(cur_data, fields, cur_budget)
                    if name in weapon_meshes:
                        zero_hud_icon.pose_weapon(cur_data, b, e, name, model_parts)
                    available = remaining - models_left * NATIVE_PIXELS
                    icon, bounds, centre_depth = _project_icon(name, model_parts, diffuse, weapon_meshes, available)
                    if icon:
                        icon_name = "mesh." + name
                        remaining -= icon[0] * icon[1]
                        if remaining < 0 or (icon_name not in art and len(art) >= MAX_TEXTURES):
                            raise ConfigError("oversized interface art")
                        path = cur_base / (icon_name + ".png")
                        with atomic_output(out, HUD / path) as dest:
                            write_picture(dest, *icon)
                        art[icon_name] = path.as_posix()
                        meshes[name] = icon_name
                        extents[icon_name] = bounds
                        if centre_depth:
                            depths[icon_name] = centre_depth
    side_dir = archive_path(lvl_pc, "side")
    pending = {name for name in weapon_meshes if name not in meshes and SAFE.fullmatch(name)}
    if pending and side_dir.is_dir():
        # Keep the main armies first when multiple packages contain the same weapon.
        armies = {"all", "cis", "imp", "rep"}
        archives = sorted((file for file in side_dir.iterdir() if file.suffix.lower() == ".lvl"
                           and SAFE.fullmatch(file.stem.lower())),
                          key=lambda file: (file.stem.lower() not in armies, file.name.lower(), file.name))
        for side_file in archives:
            if not pending:
                break
            if not side_file.is_file() or side_file.stat().st_size < 8:
                continue
            with side_file.open("rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as data:
                sections = list(iter_all_archives(data))
                budget = ArchiveBudget()
                found = {}
                needed_tex = set()
                for s_start, s_end in sections:
                    for tag, b, e in ucfb_chunks(data, s_start, s_end):
                        if tag != b"modl":
                            continue
                        name = (node_name(data, b, e) or "").lower()
                        if name in pending and name not in found:
                            fields = list(checked_chunks(data, b, e, budget))
                            found[name] = b, e, fields
                            needed_tex.update(_mesh_textures(data, fields, budget))
                if not found:
                    continue
                base = Path("side") / side_file.stem.lower() / hashlib.sha256(data).hexdigest()
                side_tex = {}
                for s_start, s_end in sections:
                    for tag, b, e in ucfb_chunks(data, s_start, s_end):
                        if tag != b"tex_":
                            continue
                        name = (node_name(data, b, e) or "").lower()
                        if name not in needed_tex or name in side_tex:
                            continue
                        parsed = decode_texture(data, b, e, lazy=True, decodable=SWBF2_DECODABLE)
                        if parsed and parsed[1] is not None:
                            img = parsed[1]
                            side_tex[name] = (img.width, img.height, bytes(img.rgba))
                def side_diffuse(name):
                    return side_tex.get(name) or diffuse(name)
                for name in sorted(found):
                    b, e, fields = found[name]
                    model_parts = zero_hud_icon.parts(data, fields, budget)
                    zero_hud_icon.pose_weapon(data, b, e, name, model_parts)
                    available = remaining - (len(pending) - 1) * NATIVE_PIXELS
                    icon, bounds, centre_depth = _project_icon(name, model_parts, side_diffuse, weapon_meshes, available)
                    if not icon:
                        continue
                    icon_name = "mesh." + name
                    remaining -= icon[0] * icon[1]
                    if remaining < 0 or (icon_name not in art and len(art) >= MAX_TEXTURES):
                        raise ConfigError("oversized interface art")
                    path = base / (icon_name + ".png")
                    with atomic_output(out, HUD / path) as dest:
                        write_picture(dest, *icon)
                    art[icon_name] = path.as_posix()
                    meshes[name] = icon_name
                    extents[icon_name] = bounds
                    if centre_depth:
                        depths[icon_name] = centre_depth
                    pending.discard(name)
    if not {"1playerhud", "hudtransforms"}.issubset(trees):
        raise ConfigError("missing battle viewport or transforms")
    catalog = {"trees": trees, "textures": art, "meshes": meshes, "languages": languages,
               "bounds": {k: v for k, v in sorted(extents.items()) if v}, "languageTables": LANGUAGE_TABLES,
               "equipmentArt": EQUIPMENT_ART}
    if depths:
        catalog["depths"] = {k: v for k, v in sorted(depths.items())}
    write_json(out, HUD / "presentation.json", catalog)
    return catalog


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--game", help="2005 installation, defaults to BFE_SWBF2_DIR")
    parser.add_argument("--out", required=True, type=Path, help="prepared 2005 family root")
    args = parser.parse_args()
    root = lvl_pc_dir(args.game)
    if root is None:
        parser.error("could not locate the installation")
    result = write_battle_interface(root, args.out)
    collections = ("trees", "textures", "meshes", "languages", "bounds")
    print(", ".join(f"{len(result[name])} {name}" for name in collections))


if __name__ == "__main__":
    main()
