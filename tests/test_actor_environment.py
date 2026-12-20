"""Synthetic SWBF2 armor, reflection maps and a same-named diffuse surface."""
import json
import struct
import sys
import tempfile
import unittest
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))
from test_addon_import import chunk  # noqa: E402
from extract import write_actor  # noqa: E402
from extract_swbf2 import _fix_material_textures, _material_bucket  # noqa: E402
import zero_model as model  # noqa: E402
import zero_reflections as reflections  # noqa: E402
import zero_texture as texture  # noqa: E402

COLORS = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (0, 255, 255), (255, 0, 255), (255, 255, 0)]


def image(name, kind=2, colors=COLORS, short=False):
    info = struct.pack("<IHHHHI", texture.A8R8G8B8, 2, 2, 1, 1, kind)
    fmt = chunk(b"INFO", info)
    for r, g, b in colors:
        pixels = bytes([b, g, r, 255]) * (3 if short else 4)
        fmt += chunk(b"FACE", chunk(b"LVL_", chunk(b"BODY", pixels)))
    return chunk(b"tex_", chunk(b"NAME", name + b"\0") + chunk(b"FMT_", fmt))


def segment(flags=0x1a9, tangent=False):
    layout = model.POS | model.NORMAL | model.UV
    vertex = struct.pack("<6f", 0, 0, 0, 0, 0, 1)
    if tangent:
        layout |= model.TANGENTS
        vertex += struct.pack("<6f", 1, 0, 0, 0, 1, 0)
    vertices = b"".join(vertex + struct.pack("<2f", *uv) for uv in [(0, 0), (1, 0), (0, 1)])
    data = (chunk(b"BNAM", b"root\0") + chunk(b"MTRL", struct.pack("<6I", flags, 0xffffffff, 0xffffff, 232, 0, 0))
            + chunk(b"TNAM", struct.pack("<I", 0) + b"armor\0")
            + chunk(b"TNAM", struct.pack("<I", 1) + b"normal\0")
            + chunk(b"TNAM", struct.pack("<I", 3) + b"Chrome.TGA\0")
            + chunk(b"IBUF", struct.pack("<I3H", 3, 0, 1, 2))
            + chunk(b"VBUF", struct.pack("<III", 3, len(vertices) // 3, layout) + vertices))
    return model.parse_segment(data, 0, len(data), None, swbf2=True)


class ActorEnvironment(unittest.TestCase):
    def test_world_and_prop_materials_keep_cube_scope_and_missing_map_fallback(self):
        data = image(b"Chrome") + image(b"Blue", colors=COLORS[::-1])
        cubes, buckets = {}, {}
        texture.collect_textures(data, {}, sections=[(0, len(data))], cubes=cubes)
        parts = [segment(), segment(), segment(), segment(flags=0xa9)]
        parts[1]["environment"] = "Blue"
        parts[2]["environment"] = "Missing"
        reflections.mark_surfaces(parts)
        for part in parts:
            _material_bucket(buckets, part, False)
        self.assertEqual(len(buckets), 4)
        world = [bucket.extra for bucket in buckets.values()]
        prop = {"material": dict(parts[0]["material"])}
        with tempfile.TemporaryDirectory() as tmp:
            paths = reflections.write_surfaces(Path(tmp), [world, [prop]], cubes)
            self.assertEqual(len(paths), 2)
            self.assertTrue(all((Path(tmp) / filename).exists() for filename in paths.values()))
            materials = [m["material"] for m in world]
            self.assertEqual(materials[0]["sourceBump"], "normal")
            self.assertEqual(materials[0]["environmentAtlas"], prop["material"]["environmentAtlas"])
            self.assertNotEqual(materials[0]["environmentAtlas"], materials[1]["environmentAtlas"])
            for m in materials[2:]:
                self.assertNotIn("environmentAtlas", m)

    def test_cube_scope_dimension_and_integrity(self):
        cubes, textures = {}, {}
        data = (image(b"bad", colors=COLORS[:5]) + image(b"short", short=True) + image(b"flat", kind=1)
                + image(b"Chrome") + image(b"CHROME", colors=COLORS[::-1]) + image(b"Chrome", kind=1))
        texture.collect_textures(data, textures, sections=[(0, len(data))], cubes=cubes)
        self.assertEqual(set(cubes), {"chrome"})
        self.assertEqual(set(textures), {"flat", "Chrome"})
        self.assertTrue(all(f._rgba is None for f in cubes["chrome"]))
        self.assertEqual([tuple(f.rgba[:3]) for f in cubes["chrome"]], COLORS)
        for flags in [0xa9, 0x101, 0x188, 0x199]:
            self.assertIsNone(reflections.cube(segment(flags=flags), cubes))
        self.assertIsNone(reflections.cube(segment(), {}))

    def test_six_faces_and_tangent_branch_survive_actor_write(self):
        data = image(b"Chrome") + image(b"armor", 1) + image(b"normal", 1)
        cubes, textures = {}, {}
        texture.collect_textures(data, textures, sections=[(0, len(data))], cubes=cubes)
        parts = [segment(), segment(tangent=True), segment(flags=0xa9)]
        models = {"unit": parts}
        self.assertFalse(_fix_material_textures((models,), textures))
        skeleton = {"names": ["root"], "parents": [None], "local": [[1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]]}
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            actor = write_actor(models, {"unit": skeleton}, "unit", out, swbf2=True)
            self.assertEqual([p["bump"] for p in actor["parts"]], [None, "normal", None])
            agreement = (out / "unit.json").read_bytes()
            reflections.write(out, "unit", parts, cubes)
            self.assertEqual((out / "unit.json").read_bytes(), agreement)
            records = json.loads((out / "unit.env.json").read_bytes())["parts"]
            self.assertEqual(records[0]["slot1"], "normal")
            self.assertFalse(records[0]["tangents"])
            self.assertTrue(records[1]["tangents"])
            self.assertEqual(records[0]["atlas"], records[1]["atlas"])
            self.assertNotIn("atlas", records[2])
            png = (out / records[0]["atlas"]).read_bytes()
            self.assertEqual(struct.unpack_from(">II", png, 16), (6, 4))
            rows = zlib.decompress(png[41:41 + int.from_bytes(png[33:37], "big")])
            for i, color in enumerate(COLORS):
                start = 50 * (i // 3) + 1 + 8 * (i % 3)
                self.assertEqual(tuple(rows[start:start + 3]), color)
            reflections.write(out, "unit", [{}], {})
            self.assertFalse((out / "unit.env.json").exists())


if __name__ == "__main__":
    unittest.main()
