"""Synthetic 2005 side and alternate actor cloth, including the munged property IDs."""

import json
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from test_addon_import import chunk, ucfb
from test_extract_swbf2 import _make_entc, _make_modl_swbf2, _make_tex
from test_swbf2_readers import lvl
import extract_swbf2 as side
import zero_swbf2


def surface(model, name, offset=0, pin="waist"):
    data = (b"lining\0" + struct.pack("<I9f6fII", 3, 0, 0, 0, 1, 0, 0, 0, 1, 0,
                                     0, 0, 1, 0, 0, 1, 1, 1)
            + pin.encode() + b"\0" + struct.pack("<9I", 1, 0, 1, 2, 1, 0, 1, 0, 0))
    collision = struct.pack("<I", 1) + b"root\0" + struct.pack("<I15f", 0, 1, *([0.] * 14))
    return chunk(b"CLTH", chunk(b"INFO", model.encode() + b"\0") + chunk(b"NAME", name.encode() + b"\0")
                 + chunk(b"PRNT", b"root\0") + chunk(b"DATA", data) + chunk(b"COLL", collision)
                 + chunk(b"XFRM", struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, offset, 0, 0)))


class ClothTests(unittest.TestCase):
    def test_cloth_follows_the_selected_model_when_two_packages_use_the_same_name(self):
        model = _make_modl_swbf2("coat", "lining")
        archive = ucfb(lvl("first", model, surface("coat", "trim", 1)),
                       lvl("second", model, surface("coat", "trim", 2)))
        for requests, offset in [(["second"], 2), (["first", "second"], 1), (["second", "first"], 1)]:
            sections = zero_swbf2.package_sections(archive, requests)
            piece, = side._model_cloth(archive, sections)["coat"]
            self.assertEqual(piece["transform"][9], offset)

    def test_side_keeps_distinct_pieces_and_explicit_meshes_without_contaminating_siblings(self):
        archive = ucfb(
            _make_entc("basic", "soldier", [("GeometryName", "Knight"), ("ClothODF", "cape")]),
            _make_entc("dressed", "basic", [("ClothODF", "sash"), ("ClothODF", "SASH"),
                                             ("ClothODF", "collar"), ("ClothODF", "variant")]),
            _make_entc("bare", "soldier", [("GeometryName", "plain"), ("ClothODF", "variant")]),
            _make_entc("cape", "cloth", [("AttachedMesh", "knight")]),
            _make_entc("variant", "cloth", [("AttachedMesh", "concept"), ("GeometryName", "hood")]),
            _make_entc("sash", "cloth", [("GeometryName", "belt")]),
            _make_entc("collar", "cloth", [("AttachedMesh", "KNIGHT"), ("GeometryName", "trim")]),
            surface("concept", "variant"), surface("hood", "hood"), surface("belt", "ribbon"),
            surface("trim", "ruff"), surface("Knight", "cape"), surface("Knight", "cape", 1),
            surface("Knight", "cape_low1"), surface("Knight_LOW1", "cape"), _make_tex("lining"),
            lvl("basic", surface("Knight", "cape")), lvl("dressed", surface("Knight", "cape")))
        with tempfile.TemporaryDirectory() as folder, patch.object(side, "PUBLIC", Path(folder)), \
                patch.object(side, "read_archive", return_value=archive), \
                patch.object(side.zero_addon, "localization", return_value={}):
            out = Path(folder) / "sides/army"
            for requests in (["basic"], ["basic", "bare", "dressed"], ["dressed", "bare", "basic"]):
                side.extract_side_swbf2("army", requests, [])
                units = json.loads((out / "units.json").read_bytes())
                cloth = json.loads((out / "cloth.json").read_bytes())
                self.assertIn("lining", units["textures"])
                self.assertNotIn("knight_low1", cloth)
                self.assertEqual([p["transform"][9] for p in cloth["knight"]], [0, 1])
                self.assertEqual(units["units"]["basic"]["cloth"], ["cape"])
                if "dressed" in requests:
                    self.assertNotIn("cloth", units["units"]["bare"])
                    dressed = units["units"]["dressed"]
                    self.assertEqual(dressed["cloth"], ["cape", "ribbon", "ruff"])
                    self.assertEqual(dressed["clothMeshes"], {"belt": "sash", "trim": "collar"})

    def test_skin_binds_selected_package_joints_texture_and_resolved_settings(self):
        keys = {"5caf15e1": "HardEdge", "6eb957f3": "ParticleMass", "de112858": "CrossConstraint",
                "415e2b30": "WindDirection", "94dd79b9": "BendConstraint", "8311cd99": "StretchConstraint",
                "4e994b61": "MaxAcceleration"}
        for key, name in keys.items():
            self.assertEqual(zero_swbf2.property_name(int(key, 16)), name)
        props = [("HardEdge", "1"), ("ParticleMass", "2"), ("CrossConstraint", "0"), ("WindDirection", "100 -120")]
        archive = ucfb(
            lvl("first", surface("coat", "kama", 1)),
            lvl("second", surface("coat", "kama", 2), surface("coat", "kama", 2),
                surface("coat_low1", "kama"), surface("coat", "bad", pin="other"),
                _make_entc("trim", "cloth", props[:2]),
                _make_entc("kama", "trim", [("AttachedMesh", "Coat"), *props[2:]])))
        skeleton = {"names": ["root", "waist"], "parents": ["", "root"]}
        with tempfile.TemporaryDirectory() as folder:
            stem = Path(folder) / "selected"
            sections = zero_swbf2.package_sections(archive, ["second"])
            side.write_skin_cloth(archive, sections, "COAT", skeleton, stem, lambda n: f"second_{n}")
            piece, = json.loads(stem.with_suffix(".cloth").read_bytes())["coat"]
            self.assertEqual((piece["name"], piece["transform"][9], piece["textureKey"]), ("kama", 2, "second_lining"))
            self.assertEqual(piece["parent"], "DummyRoot")
            self.assertEqual(piece["collision"][0]["parent"], "DummyRoot")
            self.assertEqual(piece["fixedWeights"], ["waist"])
            self.assertEqual(piece["triangles"], [[0, 1, 2]])
            self.assertEqual(piece["stretchConstraints"], [[0, 1]])
            settings = dict(piece["properties"])
            for name, value in props:
                self.assertEqual(settings[name], value)
            side.write_skin_cloth(archive, sections, "bare", skeleton, stem, self.fail)
            self.assertEqual(json.loads(stem.with_suffix(".cloth").read_bytes()), {"bare": []})

    def test_skin_sources_write_the_cloth_alongside_the_selected_actor_and_publish_its_sheet(self):
        from zero_skin_sources import SkinSources

        skeleton = chunk(b"skel", chunk(b"INFO", b"coat\0\x01\0") + chunk(b"NAME", b"root\0")
                         + chunk(b"PRNT", b"\0")
                         + chunk(b"XFRM", struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0)))
        model = _make_modl_swbf2("coat", "shirt", attachment="root")
        lining = _make_tex("lining").replace(bytes([255, 128, 64, 255]), bytes([0, 0, 255, 255]))
        archive = ucfb(lvl("dry", model, skeleton, _make_tex("shirt")),
                       lvl("snow", model, skeleton, _make_tex("shirt"), lining,
                           surface("coat", "skirt", pin="root")))
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            sources = SkinSources(out, out, [])
            sources.archive = lambda _: archive
            ids = []
            for name in ("dry", "snow"):
                scope = sources.scope((("side/army.lvl", "army", (name,)),))
                ids.append(sources.actor(scope, "coat")[0])
            _, paths = sources.finish()
            self.assertEqual(len(paths), 2)
            dry, snow = [json.loads((out / "actors" / f"{key}.cloth").read_bytes())["coat"] for key in ids]
            self.assertEqual(dry, [])
            self.assertEqual([p["name"] for p in snow], ["skirt"])
            self.assertTrue((out / paths[snow[0]["textureKey"]]).is_file())
