"""Synthetic 2005 equipment and blended soldier geometry through the side writer."""

import hashlib
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / "tools"), str(HERE)]
from test_addon_import import chunk, ucfb, write  # noqa: E402
from test_extract_swbf2 import _make_entc, _make_modl_swbf2, _make_tex, lvl, locl_archive  # noqa: E402
import extract  # noqa: E402
import extract_swbf2  # noqa: E402
import zero_model  # noqa: E402
from xform import IDENTITY  # noqa: E402


class ActorDrawTests(unittest.TestCase):
    def test_side_packs_the_addon_in_its_own_space_with_its_material(self):
        skel = chunk(b"skel", chunk(b"INFO", b"gear\0\1\0") + chunk(b"NAME", b"node\0") + chunk(b"PRNT", b"\0")
                     + chunk(b"XFRM", struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, 0.25, 0, 0)))
        cls = _make_entc("runner", "soldier", [
            ("GeometryName", "body"), ("AnimatedAddon", "pack"), ("GeometryAddon", "GEAR"),
            ("AddonAttachJoint", "bone_chest"), ("AnimationAddon", "swing"),
        ])
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "GameData/data/_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={"entity.crew.runner": "Runner"}))
            write(game / "side/crew.lvl", ucfb(lvl("runner", cls, skel, _make_tex("brass"),
                                                    _make_modl_swbf2("gear", "brass", attachment="node"))))
            with mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2"}), \
                    mock.patch.multiple(extract_swbf2, GAME=game, PUBLIC=out, read_archive=Path.read_bytes), \
                    mock.patch.multiple(extract, GAME=game, PUBLIC=out):
                extract_swbf2.extract_side_swbf2("crew", ["runner"], [])
            side = out / "sides/crew"
            units = json.loads((side / "units.json").read_bytes())
            self.assertIn("brass", units["textures"])
            props = dict(units["units"]["runner"]["properties"])
            self.assertEqual(props["AddonAttachJoint"], "bone_chest")
            self.assertEqual(props["AnimationAddon"], "swing")
            self.assertEqual(props["AnimatedAddon"], "pack")
            gear = json.loads((side / "addons/gear.json").read_bytes())
            self.assertEqual(gear["bones"][0]["local"][12], .25)
            self.assertEqual(struct.unpack_from("<f", (side / "addons/gear.bin").read_bytes())[0], .25)
            header, buf = (side / "addons/gear.draw").read_bytes().split(b"\n", 1)
            attrs = json.loads(header)["attributes"]
            self.assertEqual(struct.unpack_from("<3f", buf, attrs["tangent"]), (1., 0., 0.))
            self.assertEqual(buf[attrs["vertexTint"]:][:4], bytes((255, 0, 0, 255)))

    def test_soft_skin_slot_order_float_precision_and_byte_fallback(self):
        rig = {"names": ["root", "a", "b"], "local": [IDENTITY] * 3, "parents": ["", "root", "root"],
               "model": [IDENTITY] * 3}

        def segment(exact, separate=False):
            flags = zero_model.POS | (zero_model.BONE_W if exact else 0)
            weights = struct.pack("<2f", .333, .334) if exact else b""
            lighting = chunk(b"VBUF", struct.pack("<III", 3, 24, zero_model.POS | zero_model.NORMAL)
                             + struct.pack("<6f", 0, 0, 0, 0, 0, 1) * 3) if separate else b""
            texture = b"second\0" if separate else b"sheet\0"
            return chunk(b"segm", chunk(b"TNAM", bytes(4) + texture)
                         + lighting
                         + chunk(b"VBUF", struct.pack("<III", 3, 12 + len(weights), flags) + (bytes(12) + weights) * 3)
                         + chunk(b"SKIN", struct.pack("<II", 3, 3) + bytes([85, 85, 0, 1, 2]) * 3)
                         + chunk(b"BMAP", struct.pack("<I3B", 3, 2, 0, 1))
                         + chunk(b"IBUF", struct.pack("<I3H", 3, 0, 1, 2)))

        raw = chunk(b"NAME", b"body\0") + chunk(b"INFO", bytes(72))
        raw += segment(True) + segment(True, separate=True) + segment(False)
        _, parts = zero_model.parse_model(raw, 0, len(raw), {"body": rig}, swbf2=True)
        self.assertEqual(parts[1]["normals"][0], (0., 0., 1.))
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            extract.write_actor({"body": parts}, {"body": rig}, "body", out, swbf2=True)
            buf = (out / "body.bin").read_bytes()
            actor = (out / "body.json").read_bytes()
            header, data = (out / "body.draw").read_bytes().split(b"\n", 1)
            header = json.loads(header)
            self.assertEqual(header["vertices"], hashlib.sha256(buf).hexdigest())
            for index, entry in enumerate(header["parts"]):
                streams = entry["vertexStreams"]
                self.assertEqual(entry["influencesPerVertex"], 3)
                self.assertEqual(struct.unpack_from("<9I", data, streams["joints"]), (2, 0, 1) * 3)
                self.assertEqual(struct.unpack_from("<f", buf, index * 108 + 32)[0], 2.)
                row = struct.unpack_from("<3f", data, streams["weights"])
                self.assertAlmostEqual(sum(row), 1.)
                self.assertAlmostEqual(row[1], 1 / 3 if index == 2 else .334)
            # Shared positions at a material seam must follow the very same joints.
            self.assertNotEqual(parts[0]["texture"], parts[1]["texture"])
            a, b = (part["vertexStreams"] for part in header["parts"][:2])
            for stream in ("joints", "weights"):
                self.assertEqual(data[a[stream]+24:a[stream]+36], data[b[stream]:b[stream]+12])
            for part in parts:
                del part["skinJoints"], part["skinWeights"]
            extract.write_actor({"body": parts}, {"body": rig}, "body", out, swbf2=True)
            self.assertEqual((out / "body.bin").read_bytes(), buf)
            self.assertEqual((out / "body.json").read_bytes(), actor)
            self.assertFalse((out / "body.draw").exists())
