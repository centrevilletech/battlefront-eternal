"""Synthetic 2005 map preparation and drawing-only scenery checks."""

import json
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent / "tools"), str(HERE)]

from test_extract_swbf2 import (
    _make_entc, _make_inst, _make_modl_swbf2, _make_tex, cfg_data, cfg_scop, chunk, lvl, ucfb,
)
import extract
import extract_swbf2 as exporter
from ucfb import iter_all_archives, root_section
from xform import IDENTITY
import zero_model
from zero_mod2 import install
from zero_swbf2 import resolve_class
from zero_world import CYLINDER


def transform(x):
    return struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, x, 0, 0)


def world(name, *records):
    return chunk(b"wrld", chunk(b"NAME", name.encode() + b"\0") + b"".join(records))


def flyer(model, count):
    return cfg_data("SkyObject") + cfg_scop(cfg_data("Geometry", model), cfg_data("NumObjects", count))


class SceneryTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.game = Path(tmp.name)
        self.out = self.game / "prepared"

    def read(self, file):
        return json.loads((self.out / file).read_bytes())

    def test_cleared_shapes_and_faces_are_absent_but_authored_zero_remains_universal(self):
        mesh = ([(0, 0, 0), (4, 0, 0), (0, 4, 0)], [(0, 1, 2)])
        shapes = [{"name": name, "kind": kind, "size": [1, 2, 0], "mask": 2, "matrix": IDENTITY}
                  for name, kind in (("p_-v-_log", CYLINDER), ("p_-v-_ball", 0))]
        polys = extract.new_polys()
        exporter._place_collision("rock", IDENTITY, {"rock": [(*mesh, 2)]}, {"rock": shapes}, None, polys,
                                  {"props": [("VehicleCollision", "clear")]})
        self.assertFalse(any(polys.values()))
        exporter._place_collision("rock", IDENTITY, {"rock": [(*mesh, 0), (*mesh, 3)]}, {}, None, polys,
                                  {"props": [("VehicleCollision", "none")]})
        exporter._place_collision("rock", IDENTITY, {"rock": [(*mesh, 0)]}, {"rock": shapes}, None, polys)
        self.assertEqual(list(polys["masks"]), [61, 1, 0] + [2] * 180)
        self.assertEqual(len(polys["idx"]), 3 * len(polys["masks"]))

    def test_parent_archive_only_supplies_ancestors(self):
        primary = ucfb(_make_entc("transport", "static_transport", []))
        prim = chunk(b"prim", chunk(b"INFO", b"transport\0") + chunk(b"NAME", b"extra\0")
                     + chunk(b"XFRM", transform(0)) + chunk(b"DATA", struct.pack("<I3f", 4, 1, 1, 1)))
        parent = ucfb(lvl("package", _make_entc("static_transport", "prop", [("Lighting", "dynamic")]),
                          _make_entc("unrequested", "prop", []), _make_modl_swbf2("transport", "skin"),
                          _make_tex("skin"), prim))
        sources = [(primary, [root_section(primary)])]
        models, _, _, textures, _, shapes, classes = exporter._collect_section_resources(sources, parents=[parent])
        self.assertEqual(set(classes["entc"]), {"transport", "static_transport"})
        self.assertIn(("Lighting", "dynamic"), resolve_class("entc", "transport", classes)["props"])
        self.assertFalse(models or textures or shapes)
        selected = exporter._collect_section_resources([*sources, (parent, list(iter_all_archives(parent)))])
        self.assertEqual(len(selected[5]["transport"]), 1)

    def prepare(self, data, shared=(), only="map"):
        path = self.game / "bay.lvl"
        path.write_bytes(data)
        with (mock.patch.dict(os.environ, {"BFE_FAMILY": "swbf2", "BFE_MOD_PARENTS": ""}),
              mock.patch.object(extract, "map_archive", return_value=path),
              mock.patch.object(extract, "shared_archives", return_value=list(shared)),
              mock.patch.object(exporter, "read_archive", Path.read_bytes),
              mock.patch.object(exporter, "GAME", self.game),
              mock.patch.object(exporter, "PUBLIC", self.out),
              mock.patch("ktx2.encode_optional"),
              mock.patch.object(sys, "argv", ["extract.py", "bay", "--only", only, *(["--with-scenery"] if only == "map" else [])])):
            self.assertEqual(extract.main(), 0)
        return self.read("maps/bay/map.json")

    def test_mod_map_writes_all_packs_in_its_own_layer_and_texture_scope(self):
        water = chunk(b"WATR", chunk(b"INFO", struct.pack("<IIfffI", 2, 2, 32, 32, 32, 4))
                      + chunk(b"LAYR", b"sea\0" + struct.pack("<If", 10, -72.5)) + chunk(b"WMAP", b"\x10\x01"))
        fx = chunk(b"fx__", cfg_data("Effect", "Water") + cfg_scop(cfg_data("MainTexture", "sea"), cfg_data("Tile", 3, 3)))
        rig = chunk(b"skel", chunk(b"INFO", b"TREE\0" + struct.pack("<H", 2))
                    + chunk(b"NAME", b"root\0Branch\0") + chunk(b"PRNT", b"\0root\0")
                    + chunk(b"XFRM", transform(3) + transform(5)))
        stem = _make_entc("trunk", "prop", [("GeometryName", "tree"), ("AttachOdf", "Leaves.ODF"),
                          ("AttachToHardPoint", "branch"), ("AttachToHardPoint", "missing"),
                          ("AttachOdf", "nest"), ("AttachToHardPoint", "BRANCH")])
        energy = _make_modl_swbf2("tree", "skin").replace(
            struct.pack("<6I", zero_model.SWBF2_NORMAL, 0xffffffff, 0xffffffff, 0, 0, 0),
            struct.pack("<6I", zero_model.SWBF2_ENERGY, 0xffffffff, 0xffffffff, 0, 90, 7))
        shared = ucfb(_make_tex("sea"), _make_tex("mist"), _make_tex("leaves"), _make_tex("nest"),
                      _make_entc("dust", "dusteffect", [("NumParticles", "3"), ("Texture", "mist")]),
                      _make_entc("nest", "prop", []), _make_modl_swbf2("nest", "nest"),
                      _make_entc("leaves", "leafpatch", [("Texture", "Leaves.TGA"), ("Seed", "-1")]))
        data = ucfb(world("bay", _make_inst("leaves", "leaves", (7, 0, 0))),
                    lvl("bay_hunt", world("bay_hunt", _make_inst("trunk", "tree", (1, 2, 3)),
                                          _make_inst("dust", "smoke", (5, 6, 7)))),
                    chunk(b"tern", water), fx, rig, stem, energy, _make_tex("skin"))
        record = self.prepare(data, [shared])
        self.assertIsNone(record["water"])
        self.assertNotIn("missingModels", record)
        cards = record["foliage"]
        self.assertEqual(cards["classes"]["leaves"]["Seed"], 0xffffffff)
        self.assertIn("leaves", record["textures"])
        self.assertEqual([(row.get("layer"), row["matrix"][12]) for row in cards["instances"]],
                         [(None, 7), ("bay_hunt", 9)])
        sea = self.read("water/bay/water.json")
        self.assertEqual(sea["water"]["cells"], [[0, 0, 0], [1, 1, 0]])
        self.assertEqual(sea["water"]["look"]["Tile"], [3, 3])
        self.assertIn("sea", sea["textures"])
        haze = self.read("haze/bay/haze.json")
        self.assertIn("mist", haze["textures"])
        self.assertEqual(haze["atmosphere"]["dust"]["instances"][0]["layer"], "bay_hunt")
        props = self.read("attached/bay/props.json")
        self.assertIn("nest", props["textures"])
        self.assertEqual([(p["class"], p["layer"], p["position"]) for p in props["instances"]],
                         [("nest", "bay_hunt", [9, 2, 3])])
        self.assertEqual(self.read("energy/bay.json")["materials"], [
            {"texture": "skin", "flags": zero_model.SWBF2_ENERGY, "floor": 90, "speed": 7}])
        self.assertNotIn("energy", record["layers"]["bay_hunt"]["meshes"][0]["material"])
        products = install(self.out, self.game / "installed")
        for path in ("maps/bay/map.json", "maps/bay/sky/flyers.json", "energy/bay.json",
                     "water/bay/water.json", "water/bay/textures/sea.png", "haze/bay/haze.json",
                     "attached/bay/props.json", "attached/bay/props.bin", "attached/bay/props_index.bin"):
            self.assertIn(path, products)

    def test_the_sky_models_colors_stay_out_of_the_map_record(self):
        rig = chunk(b"skel", chunk(b"INFO", b"CLOUDS\0" + struct.pack("<H", 1)) + chunk(b"NAME", b"root\0")
                    + chunk(b"PRNT", b"\0") + chunk(b"XFRM", transform(0)))
        sky = chunk(b"sky_", cfg_data("DomeInfo") + cfg_scop(b"".join(
            cfg_data("DomeModel") + cfg_scop(cfg_data("Geometry", name)) for name in ("dome", "Clouds"))))
        data = ucfb(world("bay"), sky, rig, _make_modl_swbf2("dome", "skin"),
                    _make_modl_swbf2("clouds", "skin", attachment="root"), _make_tex("skin"))
        record = self.prepare(data)
        # Clients compare the map record before a join: it stays as older copies hold it.
        self.assertEqual([m["attributes"] for m in record["meshes"] if m.get("sky")], [["position", "normal", "uv"]] * 2)
        colors = self.read("domes/bay/colors.json")
        # This model has a red vertex tint and green baked lighting.
        self.assertEqual(colors, {"meshes": [None, [255, 0, 0, 255] * 3]})

        # A copy prepared before gains them from its own step, without its map prepared again.
        before = (self.out / "maps/bay/map.json").read_bytes()
        (self.out / "domes/bay/colors.json").unlink()
        self.prepare(data, only="domes")
        self.assertEqual(self.read("domes/bay/colors.json"), colors)
        self.assertEqual((self.out / "maps/bay/map.json").read_bytes(), before)

    def test_sky_tint_keeps_each_channel_and_the_full_alpha_range(self):
        dome = [("DomeModel", [], [("Geometry", ["clouds"], [])])]
        rgba = [(7, 29, 255, a) for a in (0, 128, 255)]
        colors = [[c / 255 for c in vertex] for vertex in rgba]
        part = {"indices": [0, 1, 2], "colorKind": "tint", "colors": colors}
        with mock.patch.object(exporter, "PUBLIC", self.out):
            exporter._write_domes("bay", dome, {"clouds": [part, dict(part, colorKind="lit")]})
        self.assertEqual(self.read("domes/bay/colors.json"), {"meshes": [[c for v in rgba for c in v], None]})

    def test_empty_replacement_suppresses_stock_packs(self):
        self.prepare(ucfb(world("bay")))
        self.assertIsNone(self.read("water/bay/water.json")["water"])
        self.assertIsNone(self.read("haze/bay/haze.json")["atmosphere"])
        self.assertEqual(self.read("attached/bay/props.json")["instances"], [])
        self.assertEqual(self.read("domes/bay/colors.json"), {"meshes": []})
        self.assertEqual(self.read("energy/bay.json")["materials"], [])
        self.assertEqual(self.read("maps/bay/sky/flyers.json")["flyers"], [])

    def test_sky_traffic_requires_the_missions_packages_and_keeps_distinct_flights(self):
        sky = chunk(b"sky_", flyer("BOAT", 35) + flyer("absent", 2) + flyer("boat", 15)
                    + flyer("air", 5) + flyer("escort", 3))
        data = ucfb(world("bay"), sky, _make_tex("skin"), _make_modl_swbf2("boat", "skin"))
        side = ucfb(lvl("aircraft", _make_modl_swbf2("air", "skin")), lvl("other"))
        layer = ucfb(_make_modl_swbf2("escort", "skin"))
        models, _, _, textures, *_ = exporter._collect_section_resources(
            [(d, list(iter_all_archives(d))) for d in (data, side, layer)])
        missions = {"a": {"sides": {"side": ["aircraft"]}},
                    "b": {"sides": {"side": ["other"]}, "layers": ["HUNT"]}}
        exporter._write_sky_traffic(self.out, exporter.configs(data, b"sky_")[0], missions, models,
                                   textures, [(data, [root_section(data)])], {"hunt": (layer, root_section(layer))},
                                   {"side": side}, True)
        record = self.read("flyers.json")
        self.assertEqual(record["missions"], {"a": [0, 1, 2], "b": [0, 1, 3]})
        self.assertEqual([obj["count"] for obj in record["flyers"]], [35, 15, 5, 3])
        self.assertEqual(set(record["models"]), {"boat", "air", "escort"})
        self.assertEqual((self.out / "flyers.bin").stat().st_size, 3 * 3 * 32)

    def test_tree_line_bakes_near_and_far_and_ignores_zero_spacing(self):
        def line(step):
            return cfg_data("TreeLine") + cfg_scop(cfg_data("Path", "ridge"), cfg_scop(
                cfg_data("Distance", step), cfg_data("BorderOdf", "border")))

        data = ucfb(world("bay"), chunk(b"prp_", line(10) + line(0)),
                    _make_modl_swbf2("tree", "skin"), _make_tex("skin"))
        classes = {"border": {"props": [("GeometryName", "Tree")]}}
        models, *_ = exporter._collect_section_resources([(data, [root_section(data)])])
        placed = extract.tree_lines(data, classes, {"ridge": [(0, 0, 0), (21, 0, 0)]})
        self.assertEqual([row[1][9] for row in placed], [5, 15])
        near, far = {}, {}
        exporter._bake_scenery(placed, classes, models, models, near, far)
        vertices, _, meshes = extract.save_mesh_buffers(near, far.values())
        self.assertEqual([(m["vertexCount"], m.get("far", False)) for m in meshes], [(6, False), (6, True)])
        self.assertEqual((vertices[0], vertices[3 * meshes[0]["stride"]]), (5, 15))
        near = {}
        exporter._bake_scenery(placed, classes, models, {}, near, {}, vertex_limit=3)
        _, indices, meshes = extract.save_mesh_buffers(near)
        self.assertEqual([m["vertexCount"] for m in meshes], [3, 3])
        self.assertEqual(list(indices), [0, 1, 2, 0, 1, 2])

    def test_paint_uses_only_resolved_layers_over_terrain(self):
        def layer(index, key, name):
            return cfg_data("Layer", index) + cfg_scop(cfg_data("Mesh"), cfg_scop(
                cfg_data(key, name, 12), cfg_data("UseCollision", 1)))

        data = ucfb(chunk(b"prp_", layer(0, "File", "fern") + layer(1, "grasspatch", "reed")))
        terrain = {"grid": {"size": 8, "unit": 16},
                   "positions": [(x, 2, z) for x in range(-64, 65, 16) for z in range(-64, 65, 16)],
                   "foliage": {"side": 16, "cell": 16, "origin": [-128, 128],
                               "cells": [[8, 8, 3], [9, 8, 4], [0, 0, 3]]}}
        with mock.patch("zero_foliage.placement_table", side_effect=AssertionError):
            actual = exporter._painted_scenery(data, terrain, {"reed": {}}, {"fern": []})
            self.assertEqual(exporter._painted_scenery(data, terrain, {"reed": {}}, {"fern": []}), actual)
        cards, props, layers = actual
        self.assertEqual([r["class"] for r in cards], ["reed"])
        self.assertEqual([name for name, _ in props], ["fern"])
        self.assertTrue(layers[0]["meshes"][0]["collision"])
        self.assertEqual(props[0][1][10], 2)
        dense = ucfb(chunk(b"prp_", cfg_data("Layer", 0) + cfg_scop(
            cfg_data("SpreadFactor", 1e-8), cfg_data("Mesh"), cfg_scop(cfg_data("File", "fern", 12)))))
        with self.assertRaisesRegex(ValueError, "foliage patch capacity"):
            exporter._painted_scenery(dense, terrain, {}, {"fern": []})


if __name__ == "__main__":
    unittest.main()
