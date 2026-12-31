"""Vehicle import regressions using invented geometry and seat definitions."""

import io
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))

from extract import rig_parts
from extract_swbf2 import _craft_rig_models, name_only_tracks
from zero_hash import crc
from xform import IDENTITY
import zero_fp2 as fp
from zero_swbf2 import resolve_class
from zero_vehicle2 import fire_points_placed, vehicle_pack


def hull():
    return {"names": ["root", "flap"], "parents": ["", "root"],
            "local": [IDENTITY, IDENTITY], "model": [IDENTITY, IDENTITY]}


class VehicleViews(unittest.TestCase):
    @patch("sys.stdout", new_callable=io.StringIO)
    def test_animation_diagnostic_distinguishes_missing_and_mismatched_skeletons(self, output):
        units = {"fighter": {"base": "flyer", "model": "sled", "properties": [("AnimationName", "GEAR")]}}
        models = {"sled": [{}]}
        banks = {"gear": {"clips": [{"crc": f"{crc('takeoff'):08x}",
                                     "tracks": [f"{crc(joint):08x}" for joint in ("root", "flap")]}]}}
        self.assertEqual(_craft_rig_models(units, models, {"gear": hull()}, banks), [])
        self.assertIn("fighter model sled: cannot bind AnimationName GEAR, missing model skeleton", output.getvalue())
        other = {"sled": {"names": ["root", "door"]}}
        self.assertEqual(_craft_rig_models(units, models, other, banks), ["sled"])
        self.assertIn("GEAR takeoff, 1/2 tracks have no matching skeleton joint", output.getvalue())
        previous = output.getvalue()
        self.assertEqual(_craft_rig_models(units, models, {"sled": hull()}, banks), ["sled"])
        self.assertEqual(output.getvalue(), previous)

    def test_only_materials_a_wheel_section_moves_keep_their_names(self):
        units = {"tank": {"model": "Sled", "properties": [["WheelSection", "1"], ["WheelTexture", "Belt "]]},
                 "twin": {"model": "sled", "properties": [["80841697", "belt_b"]]},
                 "bike": {"model": "bike", "properties": [["MaxSpeed", "1"]]}, "bare": {}}
        rigs = {"sled": [{"materialName": n} for n in ("belt", "belt_b", "paint")] + [{"texture": "belt"}],
                "bike": [{"materialName": "belt"}]}
        name_only_tracks(units, rigs)
        self.assertEqual(rigs, {"sled": [{"materialName": "belt"}, {"materialName": "belt_b"}, {}, {"texture": "belt"}],
                                "bike": [{}]})

    def test_a_generation_step_repeats_only_armies_with_unnamed_tracks(self):
        from zero_mission2 import PREPARED_VERSION, side_current, tracks_unnamed
        with tempfile.TemporaryDirectory() as folder:
            side = Path(folder)

            def prepared(key, part):
                (side / "units.json").write_text(json.dumps({"units": {"tank": {"properties": [[key, "belt"]]}, "man": {}}}))
                (side / "craftrigs.json").write_text(json.dumps({"models": {"sled": {"bones": [], "parts": [part]}}}))
                return tracks_unnamed(side)

            self.assertTrue(prepared("WheelTexture", {"texture": "belt"}))
            self.assertTrue(prepared("80841697", {"texture": "belt"}))
            with patch("zero_normalize2.side_products_current", return_value=True) as products:
                self.assertFalse(side_current(side, PREPARED_VERSION - 1))
                self.assertTrue(side_current(side, PREPARED_VERSION), "a complete library stays playable")
                self.assertFalse(prepared("WheelTexture", {"texture": "belt", "materialName": "belt"}))
                self.assertTrue(side_current(side, PREPARED_VERSION - 1))
                products.return_value = False
                self.assertFalse(side_current(side, PREPARED_VERSION))
            self.assertFalse(prepared("MaxSpeed", {"texture": "belt"}))
            (side / "craftrigs.json").unlink()
            self.assertFalse(tracks_unnamed(side), "an army with no rigs has nothing to name")

    def test_shared_vertices_stay_on_their_own_joint(self):
        part = {"positions": [(i, 0, 0) for i in range(4)], "normals": [(0, 1, 0)] * 4,
                "uvs": [(0, 0), (0, 1), (1, 1), (1, 0)], "indices": [0, 1, 2, 2, 3, 0],
                "joints": [0, 0, 1, 1]}
        kept, = rig_parts([part], hull(), keep_hard_skin=True)
        self.assertIsNone(kept["bone"])
        self.assertEqual(kept["joints"], [0, 0, 1, 1])
        self.assertEqual(kept["indices"], [0, 1, 2, 2, 3, 0])
        self.assertEqual(kept["uvs"], part["uvs"])

    @patch.dict("os.environ", BFE_MOD_REPLACES="1")
    def test_missing_socket_does_not_drop_seats_collision_or_good_muzzles(self):
        props = [("GeometryName", "sled"), ("PilotPosition", "root"), ("WeaponName", "lamp"),
                 ("FirePointName", "missing"), ("FlyerSection", "GUNNER"), ("WeaponName", "lamp"),
                 ("FirePointName", "other"), ("FirePointName", "Flap"),
                 ("OrdnanceCollision", "hull"), ("SoldierCollision", "CLEAR")]
        cat = {"entc": {"craft": {"name": "craft", "base": "flyer", "props": props}}, "wpnc": {}}
        classes = {"craft": resolve_class("entc", "craft", cat)}
        shapes = [{"name": n, "kind": 4, "size": [1, 2, 3], "matrix": IDENTITY, "mask": 0}
                  for n in ("Hull", "LandingGear")]
        pack = vehicle_pack(classes, cat, {"sled": hull()}, {"sled": shapes}, {}, [])
        craft = pack["classes"]["craft"]
        self.assertTrue(fire_points_placed(craft))
        pilot, gunner = craft["seats"]
        self.assertEqual(pilot["weapons"][0]["firePoints"], [])
        point, = gunner["weapons"][0]["firePoints"]
        self.assertEqual(craft["points"][point]["joint"], 1)
        self.assertEqual(craft["collisionCleared"], {"hull": 1, "landinggear": 17})
        self.assertEqual(len(pack["models"]["sled"]["primitives"]), 2)
        self.assertEqual({p["name"] for p in craft["unresolvedPoints"]}, {"missing", "other"})
        self.assertFalse(vehicle_pack(classes, cat, {}, {}, {}, [])["classes"])

    def test_views_are_inherited_and_overridden_by_named_seat(self):
        def section(name, value):
            return {"name": name, "properties": [("FirstPerson", value)]}
        rec = {"vehicleSections": [section("BODY", "side/p;pilot"), section("Rear", "side/r;gun"),
                                   section("REAR", "side/r;scope"), section("left", "side/l;old"),
                                   section("Left", "")]}
        self.assertEqual(list(fp._vehicle_views(rec)), [("body", "side/p;pilot"), ("rear", "side/r;scope")])
        self.assertEqual(fp._cockpit_id("SIDE\\p;Pilot"), fp._cockpit_id("side/p;pilot"))
        self.assertNotEqual(fp._cockpit_id("local/p;pilot"), fp._cockpit_id("side/p;pilot"))

    def test_cockpit_uses_placed_geometry_without_an_arm_skeleton(self):
        part = {"positions": [(0, 2, 1), (1, 2, 1), (0, 3, 1)], "local_positions": [(0, 0, 0)] * 3,
                "normals": [(0, 0, -1)] * 3, "uvs": [(0, 0), (0, 1), (1, 1)], "indices": [0, 1, 2],
                "texture": "glass", "material": {"flags": 1, "detail": "dust"}}
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            record, names = fp._write_rig("panel", [part], None, out, cockpit=True)
            self.assertEqual(names, {"glass", "dust"})
            self.assertEqual(record["bones"], 0)
            model = json.loads((out / "panel.json").read_bytes())
            self.assertIsNone(model["parts"][0]["bone"])
            self.assertEqual(struct.unpack_from("<3f", (out / "panel.bin").read_bytes()), (0, 2, 1))
