"""The 2004 game's first-person views of vehicles and turrets: the cockpit, gun
sight or camera frame each seat's `FirstPerson` names, written for every seat of
the copy to common/cockpits/.

`FirstPerson` is an archive of the FPM folder and a model in it
("ALL\\\\allxwing;all_1st_cockpit_xwing"). The game draws the model over the view,
in the view's own frame, moved 1.5 m down and 1.5 m ahead, and has it follow the
view's turn at `CockpitTension` a second.

cockpits.json holds each model's parts by its source in lower case (forward
slashes), the turret classes' sources, and the tension of each class's sources; a
vehicle's seats name their own in its map's vehicles.json. A source whose archive
or model the copy lacks (the K-wing's, the landspeeder's) is left out: that seat
keeps the plain view. A new preparation and content prepared before this folder
existed both get it from this tool run by itself (tools/prepare.py --additions).
It is only drawn: it is not part of the content fingerprint.
"""

import json
import shutil
import struct
from pathlib import Path
from uuid import uuid4

import zero_addon
import zero_family
from extract import collect_models, collect_textures, first_person_archive, write_meshes, write_textures
from zero_language import common_archive
from zero_odf import entity_classes, property_name
from zero_hash import fnv1a
from zero_paths import GAME, PUBLIC, read_archive, resolve
from zero_retry import replace

FOLDER = "common/cockpits"
FILE = f"{FOLDER}/cockpits.json"
VERSION = 1
TENSION = property_name(fnv1a("CockpitTension"))
TURRETS = ("armedbuilding", "armedbuildingdynamic", "turret")


def canonical(source):
    """The spelling both the list and the game client look a source up by."""
    return source.strip().replace("\\", "/").lower()


def views(classes):
    """({turret class: source}, {class: {source: tension}}) of an archive's classes, each seat's section read as
    tools/zero_vehicle.py reads it: what stands before the first section is the BODY's, which may open again."""
    turrets, tensions = {}, {}
    for name, record in classes.items():
        sections = [("BODY", {})]
        for key, value in record["props"]:
            if key == "CHUNKSECTION":
                break
            if key == "ControlSection":
                if value != "BODY" or sections[-1][0] != "BODY":
                    sections.append((value, {}))
            elif key in ("FirstPerson", TENSION):
                sections[-1][1][key] = value
        for _, section in sections:
            source = canonical(section.get("FirstPerson", ""))
            if ";" not in source:
                continue
            if record["base"] in TURRETS:
                turrets.setdefault(name.lower(), source)
            try:
                tension = float(section.get(TENSION, ""))
            except ValueError:
                continue
            if 0 < tension < 1000:
                tensions.setdefault(name.lower(), {}).setdefault(source, tension)
    return turrets, tensions


def archives(game):
    """Every archive of the copy that can hold a vehicle or a turret: the sides, the maps, the shared one and
    the add-ons' own."""
    side = resolve(game, zero_family.profile(zero_family.SWBF1).side_dir)
    found = [*side.glob("*"), *Path(game).glob("*/*"), common_archive(game)]
    for add_on in zero_addon.add_ons(game):
        found += add_on.folder.rglob("*")
    unique = {path: None for path in sorted(found) if path.suffix.lower() == ".lvl" and path.is_file()}
    return list(unique)


def write_cockpits(game, public):
    """Writes the copy's cockpits into the content folder `public`; the list lands last."""
    turrets, tensions, sources = {}, {}, set()
    for path in archives(game):
        try:
            classes = entity_classes(read_archive(path))
        except (OSError, ValueError, IndexError, struct.error):
            continue
        own_turrets, own_tensions = views(classes)
        for name, source in own_turrets.items():
            turrets.setdefault(name, source)
        for name, rows in own_tensions.items():
            tensions.setdefault(name, rows)
        # Soldiers' arms have their own rigs (tools/extract.py): only a seat's view is drawn whole.
        sources |= {canonical(value) for record in classes.values() if record["base"] not in ("soldier", "walkerdroid")
                    for key, value in record["props"] if key == "FirstPerson" and ";" in value}
    models, textures, wanted = {}, {}, set()
    for source in sorted(sources):
        archive_name, _, model = source.partition(";")
        path = first_person_archive(archive_name, game)
        try:
            data = path.read_bytes()
            found, skeletons, own = {}, {}, {}
            collect_models(data, found, skeletons)
            collect_textures(data, own)
        except (OSError, ValueError, IndexError, struct.error, AttributeError):
            continue
        parts = next((parts for name, parts in found.items() if name.lower() == model and parts), None)
        if parts is None:
            continue
        # A cockpit is one rigid piece, in its own model's frame.
        models[source] = [{**part, "bone": None} for part in parts]
        for name, image in own.items():
            textures.setdefault(name, image)
        wanted |= {part["texture"] for part in parts if part["texture"]}
    out = Path(public) / FOLDER
    part = out.with_name(f".bfe-cockpits-{uuid4().hex}.part")
    try:
        part.mkdir(parents=True)
        records = write_meshes(models, sorted(models), part, "cockpits")
        paths = write_textures(textures, wanted, part / "textures")
        (part / "cockpits.json").write_text(json.dumps({
            "version": VERSION, "models": records, "textures": {name.lower(): path for name, path in paths.items()},
            "turrets": turrets, "tension": tensions,
        }, sort_keys=True) + "\n", encoding="utf-8", newline="\n")
        (out / "textures").mkdir(parents=True, exist_ok=True)
        files = sorted((path for path in part.rglob("*") if path.is_file()), key=lambda path: path.name == "cockpits.json")
        for path in files:
            replace(path, out / path.relative_to(part))
    finally:
        shutil.rmtree(part, ignore_errors=True)
    print(f"  cockpits: {len(records)} views, {len(paths)} textures, {len(turrets)} turret classes", flush=True)
    return True


def main():
    write_cockpits(GAME, PUBLIC)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
