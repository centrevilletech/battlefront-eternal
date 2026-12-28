"""Resolve each scripted 2005 look against the files and packages read in that replay."""

import hashlib
import os
import re
from functools import cache
from pathlib import Path

from ucfb import child, chunks, cstr_at
import zero_addon
from zero_model import lod_name, material_textures, parse_model, parse_skeleton
from zero_paths import read_archive, resolve
import zero_reflections
from zero_swbf2 import package_sections
from zero_texture import collect_textures, SWBF2_DECODABLE

BODY_NAME = re.compile(r"[a-z0-9_][a-z0-9_.-]*")


def side_path(raw):
    """Only relative SIDE paths. Resolve a dc: prefix separately against the mission's own sides."""
    path = raw.split(";", 1)[0].strip().replace("\\", "/").lower()
    parts = path.split("/")
    if ":" in path or any(part in ("", ".", "..") for part in parts):
        return None
    return path if len(parts) > 1 and parts[0] == "side" and path.endswith(".lvl") else None


def side_reads(mission, reads):
    """Keep the recorder's order, including repeated reads of different packages of one file."""
    scoped = mission.get("scopedSides", {})
    for raw, *args in reads:
        path, _, suffix = raw.partition(";")
        path, addon = zero_addon.normalize_addon_path(path.strip())
        if addon and addon != mission.get("addOn"):
            continue
        local = path.startswith("dc:")
        rel = side_path(path[3:] if local else path)
        if not rel:
            continue
        side = Path(rel).stem if rel.count("/") == 1 else None
        if side in scoped and (local or side in mission.get("localOnlySides", ())):
            side = scoped[side]
            if not BODY_NAME.fullmatch(side):
                continue
            rel = f"dc:side/{side}.lvl"
        elif local and (not mission.get("addOn") or not side):
            continue
        # Like the mission preparer, a missing optional dc: side may resolve to the game.
        names = tuple(n.lower() for n in (suffix, *args) if n)
        yield rel, side, names


class Section:
    """An index of one package. Defer mesh decoding until a look actually asks for it."""

    def __init__(self, data, span):
        self.data, self.span = data, span
        self.models, self.skeletons, self.cloth = {}, {}, {}
        for tag, start, end in chunks(data, *span):
            if tag == b"modl" and (name := child(data, start, end, b"NAME")):
                model, full = lod_name(cstr_at(data, *name))
                if full:
                    self.models.setdefault(model.lower(), (start, end))
            if tag in (b"skel", b"CLTH") and (info := child(data, start, end, b"INFO")):
                model = cstr_at(data, *info).lower()
                if tag == b"skel":
                    self.skeletons.setdefault(model, (start, end))
                elif tex := child(data, start, end, b"DATA"):
                    self.cloth.setdefault(model, []).append(cstr_at(data, *tex))
        textures, self.cubes = {}, {}
        collect_textures(data, textures, sections=[span], decodable=SWBF2_DECODABLE, cubes=self.cubes)
        self.textures = {}
        for name, image in textures.items():
            self.textures.setdefault(name.lower(), image)


class Scope:
    """One ordered set of reads. A look and its fixed sheets must use this same scope."""

    def __init__(self, reads, sections):
        self.sides = {}
        self.models, self.textures, self.cubes = {}, {}, {}
        for rel, side, names in reads:
            spans = sections(rel, names)
            if not spans:
                continue
            if side:
                if side not in self.sides:
                    self.sides[side] = set(names)
                elif not names:
                    self.sides[side].clear()
                elif self.sides[side]:
                    self.sides[side].update(names)
            for section in spans:
                for model in section.models:
                    # Never splice in a same-named skeleton from another archive.
                    bones = section if model in section.skeletons else next(
                        (s for s in spans if model in s.skeletons), None)
                    self.models.setdefault(model, (section, bones))
                for name, image in section.textures.items():
                    self.textures.setdefault(name, image)
                for name, cube in section.cubes.items():
                    self.cubes.setdefault(name, cube)


class SkinSources:
    """Share only equal resolved resources, regardless of their original spelling."""

    def __init__(self, game, out, problems):
        self.game, self.out, self.problems = game, out, problems
        self.actors, self.images = {}, {}
        self.reported = set()
        # Keep caches local to this preparation, not across installs.
        self.archive = cache(self.archive)
        self.section = cache(self.section)
        self.sections = cache(self.sections)
        self.scope = cache(self.scope)
        self.decode = cache(self.decode)
        self.actor = cache(self.actor)
        self.image_id = cache(self.image_id)

    def problem(self, text):
        if text not in self.reported:
            self.reported.add(text)
            self.problems.append(text)

    def archive(self, rel):
        if rel.startswith("dc:"):
            joined = os.environ.get(zero_addon.MOD_SIDE_DIR)
            path = Path(joined) / Path(rel).name if joined else None
        else:
            path = resolve(self.game, *rel.split("/"))
        if not path or not path.is_file():
            self.problem(f"{rel}: missing side archive")
            return None
        return read_archive(path)

    def section(self, rel, span):
        return Section(self.archive(rel), span)

    def sections(self, rel, names):
        data = self.archive(rel)
        if not data:
            return []
        return [self.section(rel, span) for span in package_sections(data, names)]

    def scope(self, reads):
        return Scope(reads, self.sections)

    def image_id(self, image):
        width, height, rgba = image
        key = f"sheet_{width}_{height}_{hashlib.sha256(rgba).hexdigest()}"
        self.images.setdefault(key, image)
        return key

    def texture(self, scope, name):
        name = name.strip().lower()
        image = scope.textures.get(name) or scope.textures.get(name.removesuffix(".tga"))
        return self.image_id(image) if image else None

    def decode(self, section, bones, model):
        skeleton = parse_skeleton(bones.data, *bones.skeletons[model])
        if skeleton:
            parsed = parse_model(section.data, *section.models[model], {model: skeleton}, swbf2=True)
            if parsed:
                return skeleton, parsed[1]
        return None

    def actor(self, scope, model, addon=False):
        """Return an actor ID and its authored override mask. IDs also identify all sidecars."""
        from extract import write_actor
        from extract_swbf2 import _fix_material_textures, _soldier_root_named, write_skin_cloth

        section, bones = scope.models.get(model, (None, None))
        if not BODY_NAME.fullmatch(model) or not bones:
            return None
        decoded = self.decode(section, bones, model)
        if not decoded:
            return None
        skeleton, original = decoded
        # Material fixups are destructive and depend on the sheets available in this replay.
        parts = [dict(p, material=dict(p["material"])) for p in original]
        missing = _fix_material_textures(({model: parts},), scope.textures)
        for name in sorted(missing):
            self.problem(f"{model}: no material texture {name!r} in the selected side packages")
        sheets = {name: self.texture(scope, name) for p in parts for name in material_textures(p)}
        for part in parts:
            for owner, field in ((part, "texture"), (part, "bump"), (part["material"], "detail")):
                if owner.get(field):
                    owner[field] = sheets[owner[field]]
        cloth = tuple(self.texture(scope, n) for n in section.cloth.get(model, ()))
        cubes = tuple(zero_reflections.cube(p, scope.cubes) for p in parts)
        identity = (section, bones, model, addon, tuple(sheets.items()), cloth, cubes)
        if identity not in self.actors:
            key = f"body_{len(self.actors)}_{model}"
            root = self.out / "actors"
            named, parts = (skeleton, parts) if addon else _soldier_root_named(skeleton, parts)
            if not write_actor({key: parts}, {key: named}, key, root, swbf2=True):
                return None
            zero_reflections.write(root, key, parts, scope.cubes)
            if not addon:
                write_skin_cloth(section.data, [section.span], model, skeleton, root / key,
                                 lambda name: self.texture(scope, name))
            self.actors[identity] = key, frozenset(p.get("textureOverride", 0) for p in parts)
        return self.actors[identity]

    def finish(self, progress=None):
        from extract import write_textures
        # A few pictures at a time, so a long write still moves the step's progress.
        names = sorted(self.images)
        paths = {}
        for at in range(0, len(names), 16):
            paths.update(write_textures(self.images, names[at:at + 16], self.out / "textures"))
            if progress:
                progress(min(at + 16, len(names)) / len(names))
        return {key for key, _ in self.actors.values()}, paths
