"""Invented 2004 world materials whose parameter words have different meanings."""
import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_addon_import import chunk  # noqa: E402
import extract  # noqa: E402
import zero_model as model  # noqa: E402
from xform import IDENTITY  # noqa: E402


def world_mesh(render, flags, shader_first=False):
    layout = model.POS | model.NORMAL | model.UV
    vertices = b"".join(struct.pack("<8f", u, v, 0, 0, 0, 1, u, v)
                        for u, v in [(0, 0), (1, 0), (0, 1)])
    shader = chunk(b"RTYP", render + b"\0")
    material = chunk(b"MTRL", struct.pack("<Iff", flags, 0.03125, 0.046875))
    data = ((shader + material if shader_first else material + shader)
            + chunk(b"TNAM", struct.pack("<I", 0) + b"surface\0")
            + chunk(b"TNAM", struct.pack("<I", 1) + b"grain\0")
            + chunk(b"IBUF", struct.pack("<I3H", 3, 0, 1, 2))
            + chunk(b"VBUF", struct.pack("<III", 3, 32, layout) + vertices))
    part = model.parse_segment(data, 0, len(data), None)
    bucket = extract.Bucket(extract.material_key(part, False))
    bucket.add(part, IDENTITY)
    _, _, meshes = extract.save_mesh_buffers({bucket.key: bucket})
    return meshes[0]


class WorldMaterials(unittest.TestCase):
    def test_detail_parameters_do_not_scroll_the_base_image(self):
        for shader, flags in [(b"Detail", 0x211), (b"Detail", 0x251),
                              (b"Normal", 0x211), (b"DETAIL", 0x11)]:
            with self.subTest(shader=shader, flags=flags):
                mesh = world_mesh(shader, flags, shader_first=flags == 0x11)
                self.assertEqual(mesh["texture"], "surface")
                self.assertNotIn("scroll", mesh)

    def test_scrolling_retains_both_speeds_even_with_a_second_image(self):
        self.assertEqual(world_mesh(b"Scroll", 0x411)["scroll"], [0.03125, 0.046875])

    def test_short_2005_material_and_specular_parameters_stay_compatible(self):
        data = struct.pack("<Iff", 0x211, 0.25, -0.5)
        self.assertEqual(model.parse_material(data, 0, len(data), swbf2=True)["scroll"], [0.25, -0.5])
        data = struct.pack("<III", 0x31, 25, 0xff0000)
        self.assertEqual(model.parse_material(data, 0, len(data))["specular"], [25, 1, 0, 0])
