"""Synthetic tests for SWBF2 script-only asteroid fill importing (tools/extract_swbf2.py).

Verifies live model gathering, material/texture export, narrow map class export
(including genuinely available ChildAsteroid chains), permitted map/source scope,
and absence of static geometry/collision baking or alias guessing. Nothing retail.
"""

import json
import os
import struct
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "tools"))
sys.path.insert(0, str(HERE))

from test_addon_import import chunk, ucfb, write  # noqa: E402
from test_extract_swbf2 import _make_entc, _make_inst, _make_modl_swbf2, _make_regn, _make_tex  # noqa: E402
from test_language import text as locl_archive  # noqa: E402
from test_scripts2 import body as lua_body, script as lua_script  # noqa: E402
from test_swbf2_readers import lvl  # noqa: E402
import zero_model  # noqa: E402


def _make_bumped_modl_swbf2(name, tex_name, bump_name, verts=None, attachment=None):
    verts = verts or [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (0.0, 4.0, 0.0)]
    info72 = struct.pack("<4i6f6f2i", 1, 1, 1, 0, 0, 0, 0, 4, 4, 0, 0, 0, 0, 4, 4, 0, 0, 1)
    mtrl = struct.pack("<6I", zero_model.SWBF2_BUMPMAP | zero_model.SWBF2_NORMAL, 0xFFFFFFFF, 0xFFFFFFFF, 0, 0, 0) + b"\x00"
    flags = zero_model.POS | zero_model.NORMAL | zero_model.TANGENTS | zero_model.UV
    vbuf_body = bytearray(struct.pack("<III", len(verts), 56, flags))
    for x, y, z in verts:
        vbuf_body.extend(struct.pack("<6f", x, y, z, 0.0, 1.0, 0.0))
        vbuf_body.extend(struct.pack("<6f", 1.0, 0.0, 0.0, 0.0, 0.0, 1.0))
        vbuf_body.extend(struct.pack("<2f", 0.5, 0.5))
    ibuf_body = struct.pack("<I3H", 3, 0, 1, 2)
    segm = chunk(
        b"segm",
        chunk(b"INFO", struct.pack("<III", zero_model.TRI_LIST, len(verts), 1))
        + chunk(b"MTRL", mtrl)
        + chunk(b"RTYP", b"Bump\x00")
        + (chunk(b"BNAM", attachment.encode() + b"\x00") if attachment else b"")
        + chunk(b"TNAM", struct.pack("<I", 0) + tex_name.encode() + b"\x00")
        + chunk(b"TNAM", struct.pack("<I", 1) + bump_name.encode() + b"\x00")
        + chunk(b"VBUF", bytes(vbuf_body))
        + chunk(b"IBUF", ibuf_body),
    )
    return chunk(b"modl", chunk(b"NAME", name.encode() + b"\x00") + chunk(b"INFO", info72) + segm)


def _make_coll(name, verts=None, faces=None):
    verts = verts or [(0.0, 0.0, 0.0), (4.0, 0.0, 0.0), (0.0, 4.0, 0.0)]
    faces = faces or [(0, 1, 2)]
    info = struct.pack("<4I6f", len(verts), len(faces), 1, 0, 0, 0, 0, 4, 4, 0)
    posi = b"".join(struct.pack("<3f", *v) for v in verts)
    leaves = b"".join(
        chunk(b"LEAF", struct.pack(f"<B6B{len(f)}H", len(f), 0, 0, 0, 255, 255, 255, *f))
        for f in faces
    )
    return chunk(
        b"coll",
        chunk(b"NAME", name.encode() + b"\x00")
        + chunk(b"INFO", info)
        + chunk(b"POSI", posi)
        + chunk(b"TREE", leaves),
    )


def _make_skel(name, bones):
    """bones: list of (bone_name, parent_name, (tx, ty, tz))."""
    names_raw = b"".join(b.encode() + b"\x00" for b, _, _ in bones)
    parents_raw = b"".join(p.encode() + b"\x00" for _, p, _ in bones)
    xfrms = b"".join(
        struct.pack("<12f", 1, 0, 0, 0, 1, 0, 0, 0, 1, tx, ty, tz)
        for _, _, (tx, ty, tz) in bones
    )
    return chunk(
        b"skel",
        chunk(b"INFO", name.encode() + b"\x00" + struct.pack("<H", len(bones)))
        + chunk(b"NAME", names_raw)
        + chunk(b"PRNT", parents_raw)
        + chunk(b"XFRM", xfrms),
    )


def _extract_map(game, out, map_id, archive, *, manifests=None, env_extra=None):
    import extract as extract_mod
    import extract_swbf2

    # Use the extractor's byte-buffer path for these tiny archives. Map
    # readers can outlive the cache and keep Windows temp files locked.
    env = {"BFE_FAMILY": "swbf2", **(env_extra or {})}
    with mock.patch.dict(os.environ, env):
        with mock.patch.object(extract_swbf2, "map_file", lambda path: Path(path).read_bytes()), \
             mock.patch.object(extract_swbf2, "MAPPED", {}), \
             mock.patch.object(extract_swbf2, "CLASSES", {}), \
             mock.patch.object(extract_swbf2, "GAME", game), \
             mock.patch.object(extract_swbf2, "PUBLIC", out), \
             mock.patch.object(extract_mod, "GAME", game), \
             mock.patch.object(extract_mod, "PUBLIC", out), \
             mock.patch.object(extract_mod, "map_archive", return_value=archive):
            extract_swbf2.extract_map_swbf2(map_id, [], manifests=manifests or [])


class Swbf2AsteroidImportTests(unittest.TestCase):
    def test_space_script_props_keep_their_live_models_without_promoting_unrelated_props(self):
        from zero_mod2 import library_world_entries

        def literals(*names):
            return b"\x1bLua\x50\x01\x04\x04" + b"".join(
                b"\x04" + struct.pack("<I", len(name) + 1) + name.encode() + b"\0" for name in names)

        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            out = Path(tmp) / "base"
            write(game / "core.lvl", locl_archive(english={}))
            for name in ("common", "ingame"):
                write(game / f"{name}.lvl", ucfb())
            mission = game / "mission.lvl"
            write(mission, ucfb(
                lua_script("spa1g_ass", literals("LinkedShields", "Link_2")),
                lua_script("signs", literals("SetProperty", "IsVisible", "lamp")),
                lua_script("unplayed", literals("SetProperty", "IsVisible", "fixed")),
            ))
            world = game / "spa/spa1.lvl"
            write(world, ucfb(
                _make_tex("t"), _make_modl_swbf2("indicator", "t"), _make_coll("indicator"),
                _make_entc("indicator", "prop", [("GeometryName", "indicator")]),
                chunk(b"wrld", chunk(b"NAME", b"spa1\0") + b"".join(
                    _make_inst("indicator", n, (i * 5., 0., 0.))
                    for i, n in enumerate(("link_2", "Lamp", "fixed", "link_20")))),
            ))
            setup = {"script": "spa1g_ass", "calls": [{"name": "ScriptCB_DoFile", "args": ["signs"]}]}
            with mock.patch("extract_swbf2.mission_archive", return_value=mission):
                _extract_map(game, out, "spa1", world, manifests=[setup])
            folder = out / "maps/spa1"
            props = json.loads((folder / "props.json").read_bytes())
            self.assertEqual([x["name"] for x in props["instances"] if x.get("scriptProp")], ["link_2", "Lamp"])
            self.assertIn("indicator", props["collision"])
            self.assertEqual((folder / "index.bin").stat().st_size, 2 * 3 * 4)
            entry = library_world_entries(out, ["spa1"])["spa1"]
            self.assertEqual(entry["libraryScriptProps"], ["lamp", "link_2"])
            # A second mission on the same world does not shift stock collision or model ranges.
            entry["worlds"] = [{"read": "spa/spa1.lvl", "path": str(world)}]
            with mock.patch("extract_swbf2.mission_archive", return_value=mission), \
                 mock.patch("zero_addon.mod_world", return_value=entry):
                _extract_map(game, out / "extra", "spa1", world)
            for name in ("props.json", "props_collision.bin", "geom.bin", "index.bin", "collision.bin"):
                self.assertEqual((folder / name).read_bytes(), (out / "extra/maps/spa1" / name).read_bytes(), name)

    def test_manifest_request_parser_extracts_region_and_path_classes(self):
        from extract_swbf2 import _asteroid_fill_classes, _manifest_asteroid_requests

        manifests = [
            None,
            {"calls": [
                {"name": "FillAsteroidRegion", "args": ["reg1", "Ast_One.odf", 30, 1, 0, 0, -1, 0, 0]},
                {"function": "FillAsteroidPath", "args": ["path1", 60, "  AST_TWO ", 25, 2, 1, 1, 0, -1, -1]},
                {"name": "FillAsteroidRegion", "args": ["reg2", "ast_one", 10]},
                {"name": "FillAsteroidRegion", "args": ["too_short"]},
                {"name": "FillAsteroidPath", "args": ["short_path", 10]},
                {"name": "FillAsteroidRegion", "args": ["bad_type", 42, 10]},
                {"name": "SetMemoryPoolSize", "args": ["Asteroid", 80]},
            ]},
        ]
        self.assertEqual(_manifest_asteroid_requests(manifests), ["ast_one", "ast_two"])
        catalog = {
            "ast_one": {"base": "asteroid", "props": [("GeometryName", "mesh_one")]},
            "ast_two": {"base": "prop", "props": [("GeometryName", "mesh_two")]},
        }
        self.assertEqual(_asteroid_fill_classes(manifests, catalog), ["ast_one"])

    def test_script_only_region_and_path_asteroids_export_models_textures_classes_without_placing(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())

            hull_cls = _make_entc("spa_hull", "prop", [("GeometryName", "spa_hull")])
            sys_cls = _make_entc("spa_sys", "armedbuilding", [("GeometryName", "spa_sys")])
            reg_ast = _make_entc("ast_region", "asteroid", [
                ("GeometryName", "Ast_Region_Mesh"),
                ("MinSpeed", "1.0"),
                ("MaxSpeed", "3.0"),
                ("MinOmega", "0.0"),
                ("MaxOmega", "0.5"),
                ("MaxHealth", "12000.0"),
            ])
            path_ast = _make_entc("ast_path", "asteroid", [
                ("GeometryName", "ast_path_mesh"),
                ("MinSpeed", "0.0"),
                ("MaxSpeed", "1.0"),
                ("MaxHealth", "7000.0"),
            ])
            unused_ast = _make_entc("ast_unused", "asteroid", [
                ("GeometryName", "ast_unused_mesh"),
                ("MaxHealth", "50.0"),
            ])
            base_wrld = chunk(
                b"wrld",
                chunk(b"NAME", b"spa1\x00")
                + _make_inst("spa_hull", "hull_1", (0.0, 0.0, 0.0))
                + _make_inst("spa_sys", "sys_1", (10.0, 0.0, 0.0))
                + _make_regn("box", "ast_box", (0.0, 0.0, 0.0), (50.0, 50.0, 50.0)),
            )
            map_path = game / "spa/spa1.lvl"
            write(map_path, ucfb(
                _make_tex("hull_tex"),
                _make_tex("sys_tex"),
                _make_tex("ast_reg_tex"),
                _make_tex("ast_reg_bump"),
                _make_tex("ast_path_tex"),
                _make_tex("ast_unused_tex"),
                _make_modl_swbf2("spa_hull", "hull_tex"),
                _make_modl_swbf2("spa_sys", "sys_tex"),
                _make_skel("ast_region_mesh", [("root", "", (0.0, 0.0, 0.0)), ("hp_1", "root", (3.0, 0.0, 0.0))]),
                _make_bumped_modl_swbf2(
                    "ast_region_mesh",
                    "ast_reg_tex",
                    "ast_reg_bump",
                    verts=[(0.0, 0.0, 0.0), (200.0, 0.0, 0.0), (0.0, 200.0, 0.0)],
                    attachment="root",
                ),
                _make_coll("ast_region_mesh"),
                _make_modl_swbf2("ast_path_mesh", "ast_path_tex"),
                _make_modl_swbf2("ast_unused_mesh", "ast_unused_tex"),
                hull_cls,
                sys_cls,
                reg_ast,
                path_ast,
                unused_ast,
                base_wrld,
            ))

            manifest = {
                "calls": [
                    {"name": "FillAsteroidRegion", "args": ["ast_box", "AST_REGION", 25, 2, 1, 1, 0, -1, -1]},
                    {"name": "FillAsteroidPath", "args": ["ast_path_1", 60, "Ast_Path", 20, 1, 1, 1, 0, -1, -1]},
                ]
            }
            _extract_map(game, out, "spa1", map_path, manifests=[manifest])

            mdir = out / "maps/spa1"
            mj = json.loads((mdir / "map.json").read_text(encoding="utf-8"))
            pj = json.loads((mdir / "props.json").read_text(encoding="utf-8"))

            # Narrow class export: only placed classes + script-requested asteroid classes.
            self.assertIn("ast_region", mj["classes"])
            self.assertIn("ast_path", mj["classes"])
            self.assertNotIn("ast_unused", mj["classes"])
            self.assertEqual(mj["classes"]["ast_region"]["base"], "asteroid")
            self.assertEqual(dict(mj["classes"]["ast_region"]["properties"])["MaxHealth"], "12000.0")
            self.assertEqual(dict(mj["classes"]["ast_path"]["properties"])["GeometryName"], "ast_path_mesh")

            # Live prop geometry, materials, skeletons, and textures exported.
            self.assertIn("ast_region_mesh", pj["models"])
            self.assertIn("ast_path_mesh", pj["models"])
            self.assertNotIn("ast_unused_mesh", pj["models"])
            reg_part, = pj["models"]["ast_region_mesh"]
            self.assertEqual(reg_part["texture"], "ast_reg_tex")
            self.assertEqual(reg_part["bump"], "ast_reg_bump")
            self.assertIn("tangent", reg_part["vertexStreams"])
            self.assertEqual([b["name"] for b in pj["skeletons"]["ast_region_mesh"]], ["root", "hp_1"])
            self.assertIn("ast_region_mesh", pj["collision"])
            self.assertEqual(pj["collision"]["ast_path_mesh"]["triangleCount"], 1)
            self.assertEqual(pj["collision"]["ast_region_mesh"]["triangleCount"], 1)

            tex_keys = {k.lower() for k in mj["textures"]}
            self.assertTrue({"ast_reg_tex", "ast_reg_bump", "ast_path_tex"} <= tex_keys)
            self.assertNotIn("ast_unused_tex", tex_keys)
            for key in ("ast_reg_tex", "ast_reg_bump", "ast_path_tex"):
                self.assertTrue((mdir / mj["textures"][key]).is_file())

            # Zero static placement or world baking, and unplaced mesh vertices do not expand world bounds.
            self.assertEqual([o["class"] for o in pj["instances"]], ["spa_sys"])
            self.assertEqual([o["class"] for o in mj["placedObjects"]], ["spa_sys"])
            self.assertEqual([o["class"] for o in mj["instances"]], ["spa_hull", "spa_sys"])
            self.assertEqual([m["texture"] for m in mj["meshes"]], ["hull_tex"])
            self.assertEqual((mdir / "collision_index.bin").stat().st_size, 0)
            self.assertEqual(mj["bounds"]["max"], [50.0, 50.0, 50.0])

    def test_child_asteroids_resolve_recursively_skip_missing_and_ignore_non_asteroids(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())

            parent_ast = _make_entc("ast_large", "asteroid", [
                ("GeometryName", "ast_large_m"),
                ("ChildAsteroid", "ast_med hp_1"),
                ("ChildAsteroid", "ast_missing_child hp_2"),
                ("ChildAsteroid", "not_asteroid_child hp_3"),
            ])
            child_ast = _make_entc("ast_med", "asteroid", [
                ("GeometryName", "ast_med_m"),
                ("ChildAsteroid", "ast_small hp_1"),
                ("ChildAsteroid", "ast_large hp_2"),  # Cycle back to parent.
            ])
            grandchild_ast = _make_entc("ast_small", "asteroid", [
                ("GeometryName", "ast_small_m"),
            ])
            prop_child = _make_entc("not_asteroid_child", "prop", [
                ("GeometryName", "prop_child_m"),
            ])
            base_wrld = chunk(b"wrld", chunk(b"NAME", b"spa7\x00"))
            map_path = game / "spa/spa7.lvl"
            write(map_path, ucfb(
                _make_tex("t_large"),
                _make_tex("t_med"),
                _make_tex("t_small"),
                _make_tex("t_prop"),
                _make_modl_swbf2("ast_large_m", "t_large"),
                _make_modl_swbf2("ast_med_m", "t_med"),
                _make_modl_swbf2("ast_small_m", "t_small"),
                _make_modl_swbf2("prop_child_m", "t_prop"),
                parent_ast,
                child_ast,
                grandchild_ast,
                prop_child,
                base_wrld,
            ))

            manifest = {
                "calls": [{"name": "FillAsteroidRegion", "args": ["r1", "ast_large", 40, 3, 1, 1, 0, -1, -1]}]
            }
            _extract_map(game, out, "spa7", map_path, manifests=[manifest])

            mdir = out / "maps/spa7"
            mj = json.loads((mdir / "map.json").read_text(encoding="utf-8"))
            pj = json.loads((mdir / "props.json").read_text(encoding="utf-8"))

            self.assertEqual(sorted(mj["classes"]), ["ast_large", "ast_med", "ast_small"])
            self.assertEqual(sorted(pj["models"]), ["ast_large_m", "ast_med_m", "ast_small_m"])
            self.assertNotIn("ast_missing_child", mj["classes"])
            self.assertNotIn("not_asteroid_child", mj["classes"])
            self.assertNotIn("prop_child_m", pj["models"])
            self.assertNotIn("t_prop", {k.lower() for k in mj["textures"]})
            self.assertTrue({"t_large", "t_med", "t_small"} <= {k.lower() for k in mj["textures"]})
            # Original authored ChildAsteroid properties remain verbatim on parent class.
            child_props = [v for k, v in mj["classes"]["ast_large"]["properties"] if k == "ChildAsteroid"]
            self.assertEqual(child_props, ["ast_med hp_1", "ast_missing_child hp_2", "not_asteroid_child hp_3"])

    def test_missing_script_classes_are_never_aliased_or_synthesized(self):
        """Mirrors spa1g_1flag: script requests ast_01/ast_02 while archive only holds ast_03."""
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())

            ast_03 = _make_entc("spa1_prop_asteroid_03", "asteroid", [
                ("GeometryName", "spa1_prop_asteroidLG_03"),
            ])
            map_path = game / "spa/spa1.lvl"
            write(map_path, ucfb(
                _make_tex("ast03_tex"),
                _make_modl_swbf2("spa1_prop_asteroidlg_03", "ast03_tex"),
                ast_03,
                chunk(b"wrld", chunk(b"NAME", b"spa1\x00")),
            ))

            manifest = {
                "calls": [
                    {"name": "FillAsteroidRegion", "args": ["asteroid_region1", "spa1_prop_asteroid_02", 30, 1, 0, 0, -1, 0, 0]},
                    {"name": "FillAsteroidPath", "args": ["asteroid_path1", 10, "spa1_prop_asteroid_01", 75, 1, 0, 0, -1, 0, 0]},
                ]
            }
            _extract_map(game, out, "spa1", map_path, manifests=[manifest])

            mdir = out / "maps/spa1"
            mj = json.loads((mdir / "map.json").read_text(encoding="utf-8"))
            pj = json.loads((mdir / "props.json").read_text(encoding="utf-8"))

            self.assertEqual(mj["classes"], {})
            self.assertEqual(pj["models"], {})
            self.assertEqual(pj["instances"], [])
            self.assertNotIn("ast03_tex", {k.lower() for k in mj["textures"]})
            self.assertNotIn("missingClasses", mj)

    def test_missing_geometry_name_does_not_alias_unrelated_model_of_class_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())

            broken_geom = _make_entc("ast_broken", "asteroid", [("GeometryName", "absent_mesh")])
            non_ast = _make_entc("prop_not_ast", "prop", [("GeometryName", "prop_mesh")])
            map_path = game / "spa/spa4.lvl"
            write(map_path, ucfb(
                _make_tex("decoy_tex"),
                _make_tex("prop_tex"),
                _make_modl_swbf2("ast_broken", "decoy_tex"),
                _make_modl_swbf2("prop_mesh", "prop_tex"),
                broken_geom,
                non_ast,
                chunk(b"wrld", chunk(b"NAME", b"spa4\x00")),
            ))

            manifest = {
                "calls": [
                    {"name": "FillAsteroidRegion", "args": ["r1", "ast_broken", 10, 1, 1, 1, 0, -1, -1]},
                    {"name": "FillAsteroidRegion", "args": ["r1", "prop_not_ast", 10, 1, 1, 1, 0, -1, -1]},
                ]
            }
            _extract_map(game, out, "spa4", map_path, manifests=[manifest])

            mdir = out / "maps/spa4"
            mj = json.loads((mdir / "map.json").read_text(encoding="utf-8"))
            pj = json.loads((mdir / "props.json").read_text(encoding="utf-8"))

            self.assertEqual(list(mj["classes"]), ["ast_broken"])
            self.assertEqual(pj["models"], {})
            self.assertNotIn("decoy_tex", {k.lower() for k in mj["textures"]})
            self.assertNotIn("prop_tex", {k.lower() for k in mj["textures"]})

    def test_stock_world_mission_additions_cannot_replace_the_live_mesh_pack(self):
        from prepare import Ran
        from test_addon_import import lua_string
        import zero_addon
        import zero_mod2

        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            base = Path(tmp) / "base"
            addon = Path(tmp) / "mods/pack/QQ9"
            write(game / "core.lvl", locl_archive(english={}))
            for name in ("common", "ingame", "shell"):
                write(game / f"{name}.lvl", ucfb())
            write(addon / "addme.script", b"listing")

            def visibility(*names):
                return b"\x1bLua\x50\x01\x04\x04" + b"".join(
                    b"\x04" + lua_string(n) for n in ("SetProperty", "IsVisible", *names))

            write(addon / "data/_LVL_PC/mission.lvl", ucfb(
                lua_script("spa1c_ctf", lua_body("weft")),
                lua_script("toggle_sign", visibility("sign")),
                lua_script("toggle_layer", visibility("BEACON")),
                lua_script("other", visibility("tower_1", "not_a_prop")),
            ))
            world = game / "spa/spa1.lvl"
            parts = [_make_tex("rock"), _make_tex("rock_bump"),
                     _make_entc("indicator", "prop", [("GeometryName", "indicator")]),
                     _make_modl_swbf2("indicator", "missing_sign"), _make_coll("indicator")]
            for name in ("stock_a", "stock_b", "child", "extra", "unused", "tower"):
                kind = "armedbuilding" if name == "tower" else "asteroid"
                properties = [("GeometryName", name)]
                if name == "stock_b":
                    properties.append(("ChildAsteroid", "child hp_1"))
                # A missing image in the shared world must stay as the library
                # packed it. A different world retains the mod's usual behavior.
                image = "missing_surface" if name == "tower" else "rock"
                parts.extend((_make_entc(name, kind, properties),
                              _make_bumped_modl_swbf2(name, image, "rock_bump"), _make_coll(name)))
            # The library mission alone knows the name of this hashed package.
            write(world, ucfb(*parts, chunk(b"wrld", chunk(b"NAME", b"spa1\x00")
                                           + _make_inst("tower", "tower_1", (10.0, 0.0, 0.0))
                                           + _make_inst("indicator", "Sign", (1.0, 0.0, 0.0))),
                              lvl("spa1_assault", chunk(b"wrld", chunk(b"NAME", b"spa1\x00")
                                                        + _make_inst("indicator", "beacon", (5.0, 0.0, 0.0))))))
            stock = {"map": "spa1", "era": "gcw", "mode": "ass", "script": "spa1g_ass", "online": True}
            mission = {**stock, "era": "cw", "mode": "ctf", "script": "spa1c_ctf", "addOn": "qq9"}
            world_read = {"name": "ReadDataFile", "args": ["SPA\\spa1.lvl"]}
            a = {"name": "FillAsteroidPath", "args": ["path", 20, " STOCK_A.odf ", 3]}
            b = {"name": "FillAsteroidRegion", "args": ["field", "stock_b", 10]}
            extra = {"name": "FillAsteroidRegion", "args": ["field", "extra", 10]}
            toggle = {"name": "ScriptCB_DoFile", "args": ["toggle_sign"]}
            layer_toggle = {"name": "ScriptCB_DoFile", "args": ["toggle_layer"]}
            other = {"name": "ScriptCB_DoFile", "args": ["other"]}
            stock_read = {"name": "ReadDataFile", "args": ["SPA\\spa1.lvl", "spa1_assault"]}
            # A stock flight ceiling and world extent can lie outside every
            # placed object. An add-on that omits them must keep those bounds.
            ceiling = {"name": "SetMaxFlyHeight", "args": [1800.]}
            extent = {"name": "SetWorldExtents", "args": [2000.001]}
            higher = {"name": "SetMaxPlayerFlyHeight", "args": [2300.]}
            _extract_map(game, base, "spa1", world, manifests=[{"calls": [stock_read, a, b, ceiling, extent]}])
            library = base / "maps/spa1"
            original = {p.name: p.read_bytes() for p in library.glob("props*")}
            self.assertEqual(set(json.loads(original["props.json"])["models"]), {"stock_a", "stock_b", "child", "tower"})
            self.assertEqual(json.loads(original["props.json"])["models"]["tower"][0]["texture"], "")

            def run(tool, *args, env):
                if tool == "extract.py" and "--manifest" in args:
                    records = [json.loads(Path(args[i + 1]).read_bytes())
                               for i, flag in enumerate(args) if flag == "--manifest"]
                    self.assertEqual([m["script"] for m in records], ["spa1c_ctf"])
                    _extract_map(game, Path(env["BFE_CONTENT_DIR"]), args[0], world, manifests=records)
                return Ran(True, [])

            env = {"BFE_FAMILY": "swbf2", "BFE_BASE_CONTENT": str(base), zero_addon.MOD_ADDONS: str(addon)}
            self.addCleanup(zero_addon._MOD_WORLDS.clear)
            for case, calls, key in (("default", [], "spa1"), ("none", [world_read], "spa1"),
                                     ("some", [world_read, a], "spa1"), ("all", [world_read, a, b], "spa1"),
                                     ("new", [world_read, extra], "spa1c"), ("other", [world_read, other], "spa1"),
                                     ("unloaded", [world_read, toggle], "spa1"),
                                     ("base_prop", [world_read, toggle], "spa1c"),
                                     ("layer", [stock_read, layer_toggle, a], "spa1c"),
                                     ("higher", [world_read, higher], "spa1c")):
                out = Path(tmp) / case
                manifest = {"script": mission["script"], "calls": calls}
                if case == "unloaded":
                    manifest["loaded_scripts"] = [mission["script"]]
                with self.subTest(case=case), mock.patch.dict(os.environ, env), \
                        mock.patch.object(zero_mod2, "GAME", game), mock.patch.object(zero_mod2, "PUBLIC", out), \
                        mock.patch("prepare.emit"), mock.patch("prepare.say"), \
                        mock.patch("zero_addon.localization", return_value={}), \
                        mock.patch("zero_mod2.read_mission_list_tables", return_value={}), \
                        mock.patch("zero_mod2.listed_missions", return_value=[stock]), \
                        mock.patch("zero_mod2.addon_missions", return_value=([mission], [])), \
                        mock.patch("zero_mod2.read_mission_manifest", return_value=manifest), \
                        mock.patch("prepare.run_tool", side_effect=run):
                    status = zero_mod2.prepare_mod(SimpleNamespace(jobs=1, no_enhanced_sound=True))
                    receipt = json.loads((out / zero_mod2.RECEIPT).read_bytes())
                    self.assertEqual(status, 0, receipt["failures"])
                    self.assertEqual([m["id"] for m in receipt["missions"] if m["plays"]], [f"swbf2/{key}:cw:ctf"])
                    overlay = receipt["overlayFiles"]
                    self.assertFalse([p for p in overlay if p.startswith("maps/spa1/props")])
                    self.assertEqual(original, {p.name: p.read_bytes() for p in library.glob("props*")})
                    prepared = json.loads((out / "maps" / key / "map.json").read_bytes())
                    self.assertEqual(list(prepared["missions"]), [mission["script"]])
                    if key == "spa1":
                        self.assertNotIn("bfe_untextured", prepared["textures"])
                        self.assertIn("spa1_assault", prepared["layers"])
                        self.assertEqual(prepared["meshes"][0]["texture"], "")
                        self.assertEqual(prepared["layers"]["spa1_assault"]["meshes"][0]["texture"], "")
                        self.assertEqual(prepared["missions"][mission["script"]]["layers"], [])
                        # Only the shared pack needs inherited models. The add-on
                        # does not start declaring classes for unrelated missions.
                        expected = {"tower", "indicator"}
                        if a in calls:
                            expected.add("stock_a")
                        if b in calls:
                            expected.update(("stock_b", "child"))
                        self.assertEqual(set(prepared["classes"]), expected)
                        # The overlay may merge entries without selecting a new world layer.
                        entries = {"missions", "layers", "layerIndex", "classes", "textures", "vehiclePackSha256"}
                        baseline = json.loads((library / "map.json").read_bytes())
                        self.assertEqual({k: v for k, v in prepared.items() if k not in entries},
                                         {k: v for k, v in baseline.items() if k not in entries})
                    else:
                        self.assertFalse([p for p in overlay if p.startswith("maps/spa1/")])
                        props = json.loads((out / "maps" / key / "props.json").read_bytes())
                        self.assertEqual(props["models"]["tower"][0]["texture"], "bfe_untextured")
                        if case == "higher":
                            self.assertEqual(prepared["wireBounds"]["max"][1], 2300.)
                        elif case == "new":
                            self.assertEqual(set(props["models"]), {"extra", "tower"})
                            self.assertIn("extra", props["collision"])
                            self.assertEqual(set(prepared["classes"]), {"extra", "tower", "indicator"})
                        else:
                            sections = [prepared, *prepared["layers"].values()]
                            promoted = [o["name"] for s in sections for o in s["placedObjects"] if o.get("scriptProp")]
                            self.assertEqual(promoted, ["Sign" if case == "base_prop" else "beacon"])
                            expected = {"indicator", "tower"} | ({"stock_a"} if a in calls else set())
                            self.assertEqual(set(props["models"]), expected)
                            self.assertIn("indicator", props["collision"])

    def test_script_only_replacements_keep_the_unmodified_library_world(self):
        from prepare import Ran
        import zero_addon
        import zero_mod2

        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            base = Path(tmp) / "base"
            write(game / "core.lvl", locl_archive(english={}))
            for name in ("common", "ingame", "shell", "mission"):
                write(game / f"{name}.lvl", ucfb())
            world = game / "spa/spa1.lvl"
            write(world, ucfb(
                _make_entc("tower", "armedbuilding", [("GeometryName", "tower")]),
                _make_modl_swbf2("tower", "missing_tower"),
                _make_entc("sign", "prop", [("GeometryName", "sign")]),
                _make_modl_swbf2("sign", "missing_sign"),
                chunk(b"wrld", chunk(b"NAME", b"spa1\x00")
                      + _make_inst("tower", "tower_1", (10., 0., 0.))
                      + _make_inst("sign", "sign_1", (1., 0., 0.)))))
            stock = {"map": "spa1", "era": "gcw", "mode": "ass", "script": "spa1g_ass", "online": True}
            added = {**stock, "era": "cw", "mode": "ctf", "script": "spa1c_ctf"}
            calls = [{"name": "ReadDataFile", "args": ["SPA\\spa1.lvl"]}]
            scripts = ucfb(*(lua_script(row["script"], lua_body("weft")) for row in (stock, added)))
            write(game / "mission.lvl", scripts)
            _extract_map(game, base, "spa1", world, manifests=[{"calls": calls}])
            baseline = json.loads((base / "maps/spa1/map.json").read_bytes())

            def run(tool, *args, env):
                if tool == "extract.py" and "--manifest" in args:
                    records = [json.loads(Path(args[i + 1]).read_bytes())
                               for i, flag in enumerate(args) if flag == "--manifest"]
                    _extract_map(game, Path(env["BFE_CONTENT_DIR"]), args[0], world, manifests=records)
                return Ran(True, [])

            self.addCleanup(zero_addon._MOD_WORLDS.clear)
            for target in ("shell.lvl", "mission.lvl"):
                out = Path(tmp) / f"mod-{target}"
                patch = Path(tmp) / "patch" / target
                write(patch, scripts)
                active = [stock, added] if target == "shell.lvl" else [stock]
                env = {"BFE_FAMILY": "swbf2", "BFE_BASE_CONTENT": str(base), zero_addon.MOD_REPLACES: "patch"}
                with self.subTest(target=target), mock.patch.dict(os.environ, env), \
                        mock.patch.object(zero_mod2, "GAME", game), mock.patch.object(zero_mod2, "PUBLIC", out), \
                        mock.patch("prepare.emit"), mock.patch("prepare.say"), \
                        mock.patch("zero_mod2.load_replaces", return_value={target: patch}), \
                        mock.patch("zero_mod2.read_mission_list_tables", return_value={}), \
                        mock.patch("zero_mod2.listed_missions", side_effect=[[stock], active]), \
                        mock.patch("zero_mod2.changed_stock_maps", return_value={"spa1"}), \
                        mock.patch("zero_mod2.read_mission_manifest",
                                   side_effect=lambda _, script, **kw: {"script": script, "calls": calls}), \
                        mock.patch("prepare.run_tool", side_effect=run):
                    status = zero_mod2.prepare_mod(SimpleNamespace(jobs=1, no_enhanced_sound=True))
                    receipt = json.loads((out / zero_mod2.RECEIPT).read_bytes())
                    self.assertEqual(status, 0, receipt["failures"])
                    self.assertFalse([p for p in receipt["overlayFiles"] if p.startswith("maps/spa1/props")])
                    manifest = out / "maps/spa1/map.json"
                    if manifest.is_file():
                        self.assertEqual(json.loads(manifest.read_bytes())["meshes"], baseline["meshes"])

    def test_shared_bare_parts_do_not_hide_same_named_mod_surface_changes(self):
        from extract_swbf2 import UNTEXTURED, _keep_library_bare_surfaces

        material = {"textureMode": "missing", "missingTexture": "floor", "flags": 1}
        bare = {"texture": "", "material": material, "vertexOffset": 64}
        fallback = {**bare, "texture": UNTEXTURED}
        parts = [dict(fallback),
                 {**fallback, "texture": "replacement", "material": {"textureMode": "image"}},
                 {**fallback, "material": {**material, "flags": 2}},
                 {**fallback, "material": {**material, "missingTexture": "different"}},
                 {**fallback, "vertexOffset": 128},
                 dict(fallback)]
        library = [("panel", i, bare) for i in range(5)]
        _keep_library_bare_surfaces({"panel": parts}, library)
        self.assertEqual([p["texture"] for p in parts], ["", "replacement", *([UNTEXTURED] * 4)])

    def test_shared_model_image_name_survives_different_numbers_of_side_textures(self):
        from extract_swbf2 import _scope_model_images
        from zero_mod2 import library_world_entries
        from zero_texture import Image, write_png

        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp) / "maps/hot1"
            stock = "bfe_model_image_5"
            tex = f"textures/{stock}.png"
            write(folder / "map.json", json.dumps({"classes": {}, "textures": {stock: tex}}).encode())
            (folder / "textures").mkdir()
            turret = Image(1, 1, bytes([10, 50, 90, 255]))
            other = Image(1, 1, bytes([30, 50, 90, 255]))
            replacement = Image(1, 1, bytes([40, 50, 90, 255]))
            write_png(folder / tex, *turret)
            library = library_world_entries(Path(tmp), ["hot1"])["hot1"]
            for count, image, occupied in ((2, turret, False), (5, replacement, False), (2, turret, True)):
                with self.subTest(count=count, occupied=occupied):
                    textures = {"base": other, **{str(i): other for i in range(1, count)}}
                    if occupied:
                        textures[stock] = other
                    part = {"bump": "base", "material": {"detail": "BASE.tga"}}
                    _scope_model_images(textures, [([[part]], {"base": image})], library["libraryImageAliases"])
                    self.assertEqual(part["bump"], part["material"]["detail"])
                    self.assertEqual(part["bump"] == stock, image is turret and not occupied)
                    self.assertIs(textures[part["bump"]], image)
                    if occupied:
                        self.assertIs(textures[stock], other)

    def test_shared_model_alias_is_stable_when_two_sides_supply_the_same_pixels(self):
        from extract_swbf2 import _scope_model_images
        from zero_texture import Image, png_bytes
        import hashlib

        first = Image(1, 1, bytes([5, 6, 7, 255]))
        second = Image(1, 1, bytes([5, 6, 7, 255]))
        original = Image(1, 1, bytes([3, 4, 5, 255]))
        stock = "bfe_model_image_5"
        aliases = {stock: hashlib.sha256(png_bytes(*first)).hexdigest()}
        textures = {"base": original}
        parts = [{"texture": "base", "material": {}} for _ in range(2)]
        sides = [([[part]], {"base": image}) for part, image in zip(parts, [first, second])]
        _scope_model_images(textures, sides, aliases)
        self.assertEqual([p["texture"] for p in parts], [stock, stock])
        self.assertEqual(set(textures), {"base", stock})
        self.assertIs(textures[stock], first)
        self.assertIs(textures["base"], original)

    def test_shared_world_splits_different_skies_extra_worlds_and_local_core(self):
        from zero_mod2 import library_world_entries, world_plans

        with tempfile.TemporaryDirectory() as tmp:
            base, game, own = (Path(tmp) / k for k in ("base", "game", "addon"))
            world = {"classes": {}, "layerIndex": {"bb00ff00": "spa1_assault"},
                     "skySource": "SPA/SPA_SKY.lvl;YAV"}
            write(base / "maps/spa1/map.json", json.dumps(world).encode())
            for name in ("spa/spa1.lvl", "spa/spa_sky.lvl", "core/common.lvl"):
                write(game / name, ucfb())
            for name in ("spa/extra.lvl", "core/ingame.lvl", "core/common.lvl", "spa/spa_sky.lvl"):
                write(own / name, ucfb())

            def mission(key, *reads):
                row = {"script": key, "map": "spa1", "addOn": "qq9"}
                calls = [{"name": "ReadDataFile", "args": [path]} for path in ("spa/spa1.lvl", *reads)]
                return row, {"script": key, "calls": calls}, own, own / "mission.lvl"

            library = library_world_entries(base, ["spa1"])
            sky = "spa/spa_sky.lvl;yav"
            standard = mission("spa1g_ctf", sky, "core/common.lvl")
            for reads in ((), ("spa/spa_sky.lvl;myg",), ("dc:" + sky,),
                          (sky, "dc:spa/extra.lvl"), (sky, "dc:core/ingame.lvl"), (sky, "dc:core/common.lvl")):
                with self.subTest(reads=reads):
                    custom = mission("spa1c_ctf", *reads)
                    plans, moved, problems = world_plans([custom], game, library_entries=library)
                    self.assertEqual(problems, [])
                    self.assertEqual(moved, {"spa1c_ctf": "spa1c"})
                    self.assertNotIn("spa1", plans)
                    self.assertEqual(plans["spa1c"]["libraryLayerNames"], ["spa1_assault"])
            custom = mission("spa1c_ctf", "spa/spa_sky.lvl;myg")
            for entries in ([custom, standard], [standard, custom]):
                plans, moved, problems = world_plans(entries, game, library_entries=library)
                self.assertEqual(problems, [])
                self.assertEqual(moved, {"spa1c_ctf": "spa1c"})
                self.assertEqual(plans["spa1c"]["libraryLayerNames"], ["spa1_assault"])
                self.assertEqual(plans["spa1"]["libraryLayerNames"], ["spa1_assault"])
                self.assertNotIn("libraryAsteroids", plans["spa1c"])

    def test_split_mission_archives_keep_stock_layer_names_even_with_the_same_sky(self):
        from zero_mod2 import world_plans

        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "game"
            for name in ("spa/spa1.lvl", "spa/spa_sky.lvl"):
                write(game / name, ucfb())
            library = {"spa1": {"librarySkySource": "spa/spa_sky.lvl;yav",
                                "libraryLayerNames": ["spa1_assault"], "libraryScriptProps": ["gate"]}}
            entries = []
            for script, owner in (("spa1g_ass", None), ("spa1c_ctf", "qq9")):
                root = Path(tmp) / owner if owner else None
                row = {"map": "spa1", "script": script, "addOn": owner}
                calls = [{"name": "ReadDataFile", "args": [name]}
                         for name in ("spa/spa1.lvl", "spa/spa_sky.lvl;yav")]
                entries.append((row, {"script": script, "calls": calls}, root, (root or game) / "mission.lvl"))
            for ordered in (entries, entries[::-1]):
                plans, moved, problems = world_plans(ordered, game, library_entries=library)
                self.assertEqual(problems, [])
                self.assertEqual(moved, {"spa1c_ctf": "spa1c"})
                self.assertEqual(plans["spa1"]["libraryScriptProps"], ["gate"])
                self.assertNotIn("libraryScriptProps", plans["spa1c"])
                self.assertEqual(plans["spa1c"]["libraryLayerNames"], ["spa1_assault"])
                self.assertEqual(plans["spa1c"]["mission"], entries[1][3].as_posix())

    def test_malformed_shared_world_bounds_request_a_library_refresh(self):
        from zero_mod2 import library_world_entries

        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            path = base / "maps/spa1/map.json"
            for bounds in ({}, {"max": [2, 3, 4]}, {"min": [1, 2], "max": [2, 3, 4]},
                           {"min": [1, 2, 3], "max": [2, 0, 4]}, {"min": [1, 2, 3], "max": [2, 3, "4"]},
                           {"min": [1, 2, 3], "max": [2, 3, float("inf")]}):
                with self.subTest(bounds=bounds):
                    write(path, json.dumps({"classes": {}, "wireBounds": bounds}).encode())
                    with self.assertRaisesRegex(ValueError, "spa1.*Prepare"):
                        library_world_entries(base, ["spa1"])

    def test_only_a_new_space_prop_requires_a_separate_world(self):
        from test_addon_import import lua_string
        from zero_mod2 import library_world_entries, world_plans

        with tempfile.TemporaryDirectory() as tmp:
            game, addon = Path(tmp) / "game", Path(tmp) / "addon"
            write(game / "spa/spa1.lvl", ucfb())
            body = b"\x1bLua\x50\x01\x04\x04" + b"".join(
                b"\x04" + lua_string(n) for n in ("LinkedShields", "LINK_2"))
            archive = write(addon / "mission.lvl", ucfb(lua_script("spa1c_ctf", body)))
            row = {"script": "spa1c_ctf", "map": "spa1", "addOn": "qq9"}
            manifest = {"script": row["script"], "calls": [{"name": "ReadDataFile", "args": ["spa/spa1.lvl"]}]}
            world = {"classes": {"shield": {"base": "prop"}},
                     "instances": [{"name": n, "class": "shield"} for n in ("Link_2", "Link_20")]}
            for case in ("new", "inherited", "ground"):
                with self.subTest(case=case):
                    base = Path(tmp) / case
                    placed = [{"name": "Link_2", "scriptProp": True}] if case == "inherited" else []
                    write(base / "maps/spa1/map.json", json.dumps({**world, "placedObjects": placed}).encode())
                    if case == "ground":
                        write(base / "maps/spa1/terrain_collision.bin")
                    plans, moved, problems = world_plans([(row, manifest, addon, archive)], game, {"spa1c"},
                                                          library_entries=library_world_entries(base, ["spa1"]))
                    self.assertEqual(problems, [])
                    if case == "new":
                        self.assertEqual(moved, {"spa1c_ctf": "spa1c2"})
                        self.assertEqual(plans["spa1c2"]["nameOf"], "spa1")
                    else:
                        self.assertEqual(moved, {})
                        self.assertEqual(list(plans), ["spa1"])

    def test_same_named_addon_world_does_not_inherit_library_asteroids(self):
        from zero_mod2 import world_plans

        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "game"
            own = Path(tmp) / "own"
            write(game / "spa/spa1.lvl", ucfb())
            write(own / "spa/spa1.lvl", ucfb())
            row = {"script": "spa1c_ctf", "map": "spa1", "addOn": "qq9"}
            manifest = {"calls": [{"name": "ReadDataFile", "args": ["dc:SPA\\spa1.lvl"]},
                                  {"name": "FillAsteroidRegion", "args": ["field", "extra", 1]}]}
            plans, moved, problems = world_plans([(row, manifest, own, own / "mission.lvl")], game,
                                                  library_entries={"spa1": {"libraryAsteroids": ["stock_a"]}})
            self.assertEqual((moved, problems), ({}, []))
            self.assertNotIn("libraryAsteroids", plans["spa1"])
            self.assertEqual(plans["spa1"]["worlds"][0]["path"], (own / "spa/spa1.lvl").as_posix())

    def test_inherited_asteroid_and_extra_world_stay_within_permitted_scope(self):
        """Mirrors spa14: primary world + extra world supply asteroid classes, while
        unloaded BFE_MOD_PARENTS classes remain out of scope."""
        import zero_addon

        with tempfile.TemporaryDirectory() as tmp:
            game = Path(tmp) / "SWBF2/GameData/data/_lvl_pc"
            own = Path(tmp) / "mods/pack/356/data/_LVL_PC"
            out = Path(tmp) / "out"
            write(game / "core.lvl", locl_archive(english={}))
            write(game / "common.lvl", ucfb())
            write(game / "ingame.lvl", ucfb())
            write(own / "mission.lvl", ucfb(lua_script("spa14g_ass", lua_body("loom"))))

            primary = game / "spa/spa9.lvl"
            write(primary, ucfb(
                _make_tex("debris_tex"),
                _make_modl_swbf2("debris_mesh", "debris_tex"),
                _make_entc("spa_prop_debris1", "asteroid", [("GeometryName", "debris_mesh"), ("MaxHealth", "30000.0")]),
                chunk(b"wrld", chunk(b"NAME", b"spa9\x00")),
                lvl("spa9_ass", chunk(b"wrld", chunk(b"NAME", b"spa9_ass\x00"))),
            ))
            extra = own / "356/spa7.lvl"
            write(extra, ucfb(
                _make_tex("jagged_tex"),
                _make_tex("frag_tex"),
                _make_modl_swbf2("jagged_mesh", "jagged_tex"),
                _make_modl_swbf2("frag_mesh", "frag_tex"),
                _make_entc("ast_base", "asteroid", [
                    ("GeometryName", "jagged_mesh"),
                    ("ChildAsteroid", "ast_frag hp_1"),
                ]),
                _make_entc("ast_derived", "ast_base", [("MaxHealth", "12000.0")]),
                _make_entc("ast_frag", "asteroid", [("GeometryName", "frag_mesh")]),
                chunk(b"wrld", chunk(b"NAME", b"spa7\x00")),
            ))
            unloaded_parent = Path(tmp) / "parent.lvl"
            write(unloaded_parent, ucfb(
                _make_tex("forbidden_tex"),
                _make_modl_swbf2("forbidden_mesh", "forbidden_tex"),
                _make_entc("ast_out_of_scope", "asteroid", [("GeometryName", "forbidden_mesh")]),
            ))
            plan = {
                "spa14": {
                    "worlds": [
                        {"read": "spa/spa9.lvl", "path": str(primary), "key": None},
                        {"read": "dc:356/spa7.lvl", "path": str(extra), "key": "world.356.spa7"},
                    ],
                    "sky": None,
                    "mission": str(own / "mission.lvl"),
                }
            }
            plan_path = Path(tmp) / "worlds.json"
            write(plan_path, json.dumps(plan).encode())

            manifest = {
                "script": "spa14g_ass",
                "calls": [
                    {"name": "ReadDataFile", "args": ["SPA\\spa9.lvl", "spa9_ass"]},
                    {"name": "ReadDataFile", "args": ["dc:356\\spa7.lvl"]},
                    {"name": "FillAsteroidRegion", "args": ["Ast_02", "ast_derived", 32, 3, 1, 1, 0, -1, -1]},
                    {"name": "FillAsteroidRegion", "args": ["wreckField", "spa_prop_debris1", 80, 3, 1, 1, 0, -1, -1]},
                    {"name": "FillAsteroidRegion", "args": ["wreckField", "ast_out_of_scope", 10, 3, 1, 1, 0, -1, -1]},
                ],
            }
            try:
                _extract_map(
                    game,
                    out,
                    "spa14",
                    primary,
                    manifests=[manifest],
                    env_extra={
                        zero_addon.MOD_WORLDS: str(plan_path),
                        "BFE_MOD_PARENTS": str(unloaded_parent),
                    },
                )
            finally:
                zero_addon._MOD_WORLDS.clear()

            mdir = out / "maps/spa14"
            mj = json.loads((mdir / "map.json").read_text(encoding="utf-8"))
            pj = json.loads((mdir / "props.json").read_text(encoding="utf-8"))

            self.assertEqual(sorted(mj["classes"]), ["ast_derived", "ast_frag", "spa_prop_debris1"])
            self.assertEqual(mj["classes"]["ast_derived"]["base"], "asteroid")
            self.assertEqual(mj["classes"]["ast_derived"]["parents"], ["ast_base"])
            self.assertEqual(dict(mj["classes"]["ast_derived"]["properties"])["GeometryName"], "jagged_mesh")
            self.assertEqual(sorted(pj["models"]), ["debris_mesh", "frag_mesh", "jagged_mesh"])
            self.assertNotIn("ast_out_of_scope", mj["classes"])
            self.assertNotIn("forbidden_mesh", pj["models"])
            self.assertNotIn("forbidden_tex", {k.lower() for k in mj["textures"]})
            self.assertTrue({"debris_tex", "jagged_tex", "frag_tex"} <= {k.lower() for k in mj["textures"]})


if __name__ == "__main__":
    unittest.main()
